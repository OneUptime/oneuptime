import {
  ArchivableValueDefinition,
  getArchivableValueByTableName,
} from "../../../Utils/ArchivableValues";
import { splitCapitalRunsBeforeWords } from "../../../Utils/CapitalRuns";
import BadDataException from "../../../Types/Exception/BadDataException";
import NameTakenException from "../../../Types/Exception/NameTakenException";
import ValueTakenException from "../../../Types/Exception/ValueTakenException";
import Exception from "../../../Types/Exception/Exception";

/*
 * Postgres error codes we can turn into something the caller can act on.
 * https://www.postgresql.org/docs/current/errcodes-appendix.html
 */
const FOREIGN_KEY_VIOLATION: string = "23503";
const UNIQUE_VIOLATION: string = "23505";
const INVALID_TEXT_REPRESENTATION: string = "22P02";

// How Postgres begins the 22P02 it raises for a value it cannot read as a uuid.
const INVALID_UUID_MESSAGE_START: string = "invalid input syntax for type uuid";

// The example every message about an ID gives (ObjectID, UUIDColumnFilter).
const EXAMPLE_UUID: string = "550e8400-e29b-41d4-a716-446655440000";

/*
 * How Postgres begins a delete a foreign key refused: `update or delete on
 * table "IncidentSeverity" violates foreign key constraint ... on table
 * "Incident"` - the table whose row was being deleted, quoted. Anchored, and
 * the name excludes its own closing quote, so it reads in one pass.
 */
const DELETED_TABLE_MESSAGE: RegExp = /^update or delete on table "([^"]+)"/;

/*
 * TypeORM reports driver failures as QueryFailedError, which does not extend
 * Exception. Those fall all the way through to the generic handler in
 * StartServer and reach the client as a bare 500 `{"error": "Server Error"}`
 * with nothing to act on — the user just sees "Server Error" in the UI.
 *
 * Translate the failures a user can actually do something about into a
 * BadDataException so the API answers with a 400 and a readable message.
 * Anything we do not recognise is returned untouched, so behaviour for the
 * rest of the error surface is unchanged.
 */

interface PostgresDriverError {
  code?: string | undefined;
  message?: string | undefined;
  table?: string | undefined;
  detail?: string | undefined;
  // The constraint or index that refused the write, by its name.
  constraint?: string | undefined;
}

/*
 * The SQLSTATE that produced a translated exception, recorded on the exception
 * itself. `Exception.code` is the OneUptime ExceptionCode (a number), so the
 * driver code needs a field of its own — without it, translation is one-way and
 * a caller that recovers from one specific failure can no longer tell which
 * failure it got. RumSessionPinService is exactly that caller: it turns a
 * unique violation on (projectId, rumApplicationId, sessionId) into an
 * idempotent "already pinned" instead of an error the user has to interpret.
 */
export interface TranslatedPostgresException extends Exception {
  postgresErrorCode?: string | undefined;
  /*
   * For a write refused by a foreign key: the table that has no row with the
   * id it named ("DockerHost"). See isMissingRowOf.
   */
  postgresMissingRowTable?: string | undefined;
  /*
   * The constraint or unique index that refused the write, by name, when
   * Postgres said which: a caller that recovers from one particular unique
   * index tells it from any other (isUniqueViolationOf).
   */
  postgresConstraintName?: string | undefined;
  /*
   * For a write a unique index refused: the columns it holds, as Postgres
   * named them (["projectId", "name"]), never their values. The service
   * that ran the write finds the record that holds a taken name by them
   * (DatabaseService, NameTakenBy, #11397).
   */
  postgresKeyColumns?: Array<string> | undefined;
}

/*
 * What a translation knows about the write that failed: the table of the
 * model whose service ran it (DatabaseService.getException). A delete of a
 * value records pick from - a severity, a state, a label - that records
 * still have is answered with the way on: archive it instead. Only for a
 * row of that table itself, never one a delete of something else reached
 * by cascade (a project's statuses, when the project is deleted).
 */
export interface PostgresErrorContext {
  tableName?: string | null | undefined;
}

export default class PostgresErrorTranslator {
  public static translate(
    error: unknown,
    context?: PostgresErrorContext | undefined,
  ): unknown {
    const driverError: PostgresDriverError | null =
      this.getPostgresDriverError(error);

    if (!driverError) {
      return error;
    }

    if (driverError.code === FOREIGN_KEY_VIOLATION) {
      return this.translateForeignKeyViolation(error, driverError, context);
    }

    if (driverError.code === UNIQUE_VIOLATION) {
      return this.translateUniqueViolation(error, driverError);
    }

    if (driverError.code === INVALID_TEXT_REPRESENTATION) {
      return this.translateInvalidUuid(error, driverError);
    }

    return error;
  }

  /*
   * `throw`-friendly wrapper. Kept synchronous so callers can keep using
   * `throw translator(...)` on the synchronous throw path.
   */
  public static translateException(
    error: Exception,
    context?: PostgresErrorContext | undefined,
  ): Exception {
    return this.translate(error, context) as Exception;
  }

  /*
   * A translated exception's tags - its SQLSTATE, the constraint and the
   * columns that refused the write - copied onto one said in its place: a
   * taken name's refusal that names the record holding it (DatabaseService,
   * #11397). isUniqueViolation and isUniqueViolationOf answer for it as for
   * the one it replaces.
   */
  public static carryTags<T extends Exception>(to: T, from: unknown): T {
    if (!from || typeof from !== "object") {
      return to;
    }

    const source: TranslatedPostgresException =
      from as TranslatedPostgresException;
    const target: TranslatedPostgresException =
      to as unknown as TranslatedPostgresException;

    if (source.postgresErrorCode !== undefined) {
      target.postgresErrorCode = source.postgresErrorCode;
    }

    if (source.postgresConstraintName !== undefined) {
      target.postgresConstraintName = source.postgresConstraintName;
    }

    if (source.postgresKeyColumns !== undefined) {
      target.postgresKeyColumns = [...source.postgresKeyColumns];
    }

    if (source.postgresMissingRowTable !== undefined) {
      target.postgresMissingRowTable = source.postgresMissingRowTable;
    }

    return to;
  }

  /*
   * The exception for a duplicate the application found before the database
   * had to (see @UniqueColumnsTogether). It is tagged exactly like a
   * translated unique violation, so isUniqueViolation() answers the same way
   * whichever layer caught the duplicate. Given the unique index the
   * duplicate would have broken, isUniqueViolationOf() answers for it the
   * same way too: the responders of an escalation rule are refused before
   * the write and by their index alike, and Ask AI tells both from any other
   * refusal (#10411). It carries the code of a taken value, as the index's
   * refusal does (ValueTakenException, #10319): nothing was written.
   */
  public static createUniqueViolationException(
    message: string,
    constraintName?: string | undefined,
  ): BadDataException {
    return this.tag(new ValueTakenException(message), {
      code: UNIQUE_VIOLATION,
      constraint: constraintName,
    });
  }

  /*
   * True for a write a foreign key refused because the row it names in
   * `tableName` is not there - `Key (dockerHostId)=(...) is not present in
   * table "DockerHost"` - whether or not it has been through translate().
   * Ingest asks it to tell a resource deleted while its id sat in a cache
   * (and so resolve the resource again) from any other failure.
   */
  public static isMissingRowOf(error: unknown, tableName: string): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    const translated: TranslatedPostgresException =
      error as TranslatedPostgresException;

    if (translated.postgresErrorCode === FOREIGN_KEY_VIOLATION) {
      return translated.postgresMissingRowTable === tableName;
    }

    const driverError: PostgresDriverError | null =
      this.getPostgresDriverError(error);

    if (driverError?.code !== FOREIGN_KEY_VIOLATION) {
      return false;
    }

    return this.getMissingRowTable(driverError.detail || "") === tableName;
  }

  /*
   * True for a unique violation whether or not it has been through translate().
   * Callers that recover from a duplicate must use this rather than checking
   * `code === "23505"` themselves: by the time a service's own catch block sees
   * an error thrown out of DatabaseService, it has already been translated.
   */
  public static isUniqueViolation(error: unknown): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    if (
      (error as TranslatedPostgresException).postgresErrorCode ===
      UNIQUE_VIOLATION
    ) {
      return true;
    }

    const driverError: PostgresDriverError | null =
      this.getPostgresDriverError(error);

    return driverError?.code === UNIQUE_VIOLATION;
  }

  /*
   * True for a unique violation of the one unique index (or constraint)
   * named, whether or not it has been through translate(): the episode
   * member services retry a create that lost a race to their own index, and
   * no other refusal. False when Postgres named no constraint.
   */
  public static isUniqueViolationOf(
    error: unknown,
    constraintName: string,
  ): boolean {
    if (!this.isUniqueViolation(error)) {
      return false;
    }

    const translated: TranslatedPostgresException =
      error as TranslatedPostgresException;

    if (translated.postgresConstraintName) {
      return translated.postgresConstraintName === constraintName;
    }

    return this.getPostgresDriverError(error)?.constraint === constraintName;
  }

  private static translateForeignKeyViolation(
    error: unknown,
    driverError: PostgresDriverError,
    context?: PostgresErrorContext | undefined,
  ): unknown {
    const detail: string = driverError.detail || "";

    /*
     * DELETE blocked by a child row:
     *   Key (_id)=(...) is still referenced from table "MonitorStatusTimeline".
     */
    if (detail.includes("is still referenced from table")) {
      const referencingTable: string =
        this.getTableNameFromDetail(detail) || driverError.table || "";

      const valueRefusal: string | null = this.getValueDeleteRefusal({
        driverError: driverError,
        referencingTable: referencingTable,
        context: context,
      });

      if (valueRefusal) {
        return this.tag(new BadDataException(valueRefusal), driverError);
      }

      return this.tag(
        new BadDataException(
          referencingTable
            ? `This item cannot be deleted because ${this.humanizeTableName(
                referencingTable,
              )} records still reference it. Please delete those records first, and then try again.`
            : "This item cannot be deleted because other records still reference it. Please delete those records first, and then try again.",
        ),
        driverError,
      );
    }

    /*
     * INSERT/UPDATE pointing at a row that does not exist:
     *   Key (monitorStatusId)=(...) is not present in table "MonitorStatus".
     */
    if (detail.includes("is not present in table")) {
      const referencedTable: string = this.getTableNameFromDetail(detail) || "";

      const exception: TranslatedPostgresException = this.tag(
        new BadDataException(
          referencedTable
            ? `This request references ${this.humanizeTableName(
                referencedTable,
              )} that does not exist. Please check the request and try again.`
            : "This request references an item that does not exist. Please check the request and try again.",
        ),
        driverError,
      );

      exception.postgresMissingRowTable = referencedTable || undefined;

      return exception;
    }

    return error;
  }

  /*
   * INSERT/UPDATE colliding with an existing row:
   *   Key ("twilioAccountSID")=(AC123...) already exists.
   *
   * The column names go into the message because they tell the user which
   * field to change. The values do not: they are another row's data, and that
   * row may well belong to a different project (issue #3020 was reported
   * against exactly such a cross-tenant collision).
   */
  private static translateUniqueViolation(
    error: unknown,
    driverError: PostgresDriverError,
  ): unknown {
    const detail: string = driverError.detail || "";

    if (!detail.includes("already exists")) {
      return error;
    }

    const columns: Array<string> = this.getColumnNamesFromDetail(detail);
    const subject: string = driverError.table
      ? `A ${this.humanizeTableName(driverError.table)}`
      : "A record";

    // Taken values all the same, whichever (#10319, below).
    if (columns.length === 0) {
      return this.tag(
        new ValueTakenException(
          `${subject} with these values already exists. Please use different values and try again.`,
        ),
        driverError,
      );
    }

    const fields: string = columns
      .map((column: string): string => {
        return this.humanizeColumnName(column);
      })
      .join(", ");

    const refusal: string =
      columns.length === 1
        ? `${subject} with this ${fields} already exists. Please use a different value and try again.`
        : `${subject} with the same ${fields} already exists. Please use different values and try again.`;

    /*
     * An index that holds a record's name one of its kind (a data
     * product's, a Ceph cluster's in its project): the name is taken, and
     * nothing was written. Said with the code a program tells a taken name
     * by, as the checks before the write say it (NameTakenException,
     * #10065), so a client may ask again once the other record gives the
     * name up. The index's columns go with it, so the service that ran the
     * write can name the record that holds the name to a caller who may
     * read it (postgresKeyColumns, #11397).
     */
    if (columns.includes("name")) {
      const nameTaken: BadDataException = this.tag(
        new NameTakenException(refusal),
        driverError,
      );

      (nameTaken as TranslatedPostgresException).postgresKeyColumns = columns;

      return nameTaken;
    }

    /*
     * Any other value the index holds: taken just the same, and nothing was
     * written, so it carries the code of a taken value (ValueTakenException,
     * #10319), naming the field when the index holds one beside the
     * project.
     */
    const valueColumns: Array<string> = columns.filter(
      (column: string): boolean => {
        return column !== "projectId";
      },
    );

    return this.tag(
      new ValueTakenException(refusal, {
        field: valueColumns.length === 1 ? valueColumns[0] : undefined,
      }),
      driverError,
    );
  }

  /*
   * A value Postgres could not read as a uuid, compared with or written to a
   * uuid column:
   *   invalid input syntax for type uuid: "[object Object]"
   *
   * A filter and a write are refused before they get here, naming the column
   * (UUIDColumnFilter); this answers what reaches Postgres some other way - a
   * custom route, a statement written by hand - with a 400 instead of a
   * 500. The value is not repeated: it is whatever was bound, and need not be
   * the caller's. Any other 22P02 (an integer, a json) is left as it is.
   */
  private static translateInvalidUuid(
    error: unknown,
    driverError: PostgresDriverError,
  ): unknown {
    if (!(driverError.message || "").startsWith(INVALID_UUID_MESSAGE_START)) {
      return error;
    }

    return this.tag(
      new BadDataException(
        `An ID in this request is not valid. An ID is a UUID, such as "${EXAMPLE_UUID}". Please check the IDs in the request and try again.`,
      ),
      driverError,
    );
  }

  /*
   * Records the SQLSTATE, and the constraint Postgres named, on the
   * translated exception. See the interface above.
   */
  private static tag(
    exception: BadDataException,
    driverError: PostgresDriverError,
  ): BadDataException {
    (exception as TranslatedPostgresException).postgresErrorCode =
      driverError.code;

    if (typeof driverError.constraint === "string" && driverError.constraint) {
      (exception as TranslatedPostgresException).postgresConstraintName =
        driverError.constraint;
    }

    return exception;
  }

  private static getPostgresDriverError(
    error: unknown,
  ): PostgresDriverError | null {
    if (!error || typeof error !== "object") {
      return null;
    }

    /*
     * QueryFailedError hoists the pg fields onto itself and also keeps the
     * original under `driverError`. Prefer whichever one carries the code.
     */
    const candidate: PostgresDriverError = error as PostgresDriverError;

    if (typeof candidate.code === "string") {
      return candidate;
    }

    const driverError: unknown = (error as { driverError?: unknown })
      .driverError;

    if (
      driverError &&
      typeof driverError === "object" &&
      typeof (driverError as PostgresDriverError).code === "string"
    ) {
      return driverError as PostgresDriverError;
    }

    return null;
  }

  /*
   * The table named by `... is not present in table "DockerHost".`, the
   * detail of an INSERT or UPDATE a foreign key refused; null for any other
   * detail (a DELETE refused because rows still refer to the row says "is
   * still referenced from table").
   */
  private static getMissingRowTable(detail: string): string | null {
    if (!detail.includes("is not present in table")) {
      return null;
    }

    return this.getTableNameFromDetail(detail);
  }

  /*
   * A delete of a value records pick from (Common/Utils/ArchivableValues)
   * that rows still have, said with what to do instead - archive it - rather
   * than "delete those records first", which for a severity means deleting
   * incidents. Only when the row being deleted is of the table whose service
   * ran the delete (context.tableName); null otherwise.
   */
  private static getValueDeleteRefusal(data: {
    driverError: PostgresDriverError;
    referencingTable: string;
    context?: PostgresErrorContext | undefined;
  }): string | null {
    const ownTable: string | null | undefined = data.context?.tableName;

    if (!ownTable) {
      return null;
    }

    const match: RegExpMatchArray | null = (
      data.driverError.message || ""
    ).match(DELETED_TABLE_MESSAGE);

    if (!match || match[1] !== ownTable) {
      return null;
    }

    const value: ArchivableValueDefinition | null =
      getArchivableValueByTableName(ownTable);

    if (!value) {
      return null;
    }

    const holders: string = data.referencingTable
      ? `${this.humanizeTableName(data.referencingTable)} records`
      : "other records";

    return `This ${value.singular} can't be deleted while ${holders} still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it.`;
  }

  private static getTableNameFromDetail(detail: string): string | null {
    const match: RegExpMatchArray | null = detail.match(/table "([^"]+)"/);

    return match && match[1] ? match[1] : null;
  }

  /*
   * `Key ("twilioAccountSID")=(AC1)...` -> ["twilioAccountSID"]
   * `Key (slug)=(acme)...`              -> ["slug"]
   * `Key (a, "b")=(1, 2)...`            -> ["a", "b"]
   *
   * Postgres quotes an identifier only when it needs to, so both forms turn up
   * in the same database. Anchored on the leading `Key (` so the value list
   * that follows cannot be mistaken for the column list.
   */
  private static getColumnNamesFromDetail(detail: string): Array<string> {
    const match: RegExpMatchArray | null = detail.match(/^Key \(([^)]*)\)=/);

    if (!match || !match[1]) {
      return [];
    }

    return match[1]
      .split(",")
      .map((column: string): string => {
        return column.trim().replace(/^"(.*)"$/, "$1");
      })
      .filter((column: string): boolean => {
        return column.length > 0;
      });
  }

  /*
   * "MonitorStatusTimeline" -> "Monitor Status Timeline". Table names are the
   * PascalCase model names, so this reads well enough to put in front of a
   * user without maintaining a lookup table of display names.
   */
  private static humanizeTableName(tableName: string): string {
    return splitCapitalRunsBeforeWords(
      tableName.replace(/([a-z0-9])([A-Z])/g, "$1 $2"),
      " ",
    ).trim();
  }

  /*
   * "twilioAccountSID" -> "Twilio Account SID". Same split as table names, but
   * columns are camelCase so the first letter needs capitalising too.
   */
  private static humanizeColumnName(columnName: string): string {
    const humanized: string = this.humanizeTableName(columnName);

    return humanized.charAt(0).toUpperCase() + humanized.slice(1);
  }
}
