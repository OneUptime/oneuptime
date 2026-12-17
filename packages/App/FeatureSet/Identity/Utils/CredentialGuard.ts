import QueryOperator from "Common/Types/BaseDatabase/QueryOperator";
import Email from "Common/Types/Email";
import BadDataException from "Common/Types/Exception/BadDataException";
import HashedString from "Common/Types/HashedString";
import ObjectID from "Common/Types/ObjectID";

/*
 * Guards for identifiers that unauthenticated identity routes use as query predicates.
 *
 * Why this exists:
 *
 * Unauthenticated routes build their lookup from `BaseModel.fromJSON(req.body["data"], T)`.
 * `fromJSON` accepts `undefined` without complaining -- `JSONFunctions.deserialize(undefined)`
 * returns `{}` because `for...in` over `undefined` is a spec no-op -- so it hands back a bare
 * model whose every field is `undefined`.
 *
 * Nothing downstream rejects that. `QueryUtil.serializeQuery` has no `undefined` handling, and
 * TypeORM defaults `invalidWhereValuesBehavior.undefined` to "ignore", which silently DROPS the
 * predicate instead of matching nothing. Combined with `_findBy`'s default sort
 * (`createdAt: Descending`, limit 1), `findOneBy({ token: undefined })` stops meaning
 * "the row with this token" and starts meaning "the newest row in the table".
 *
 * The same holds for deserialized query operators (`LessThan`, `NotNull`, `NotEqual`, etc.)
 * and empty plain objects (`{}`), which either turn an equality lookup into a range/wildcard
 * scan or drop the predicate in TypeORM. Every credential or identifier that reaches a WHERE
 * clause on an unauthenticated route must be proven present and of an exact scalar/domain type
 * *before* the query runs.
 */
export default class CredentialGuard {
  /**
   * True when the value can be safely used as a query predicate.
   *
   * Rejects `undefined`, `null`, empty/whitespace-only strings, query operators
   * (`QueryOperator` / TypeORM `FindOperator`), arrays, and empty plain objects (`{}`).
   * Domain types used as predicates here (Email, ObjectID, HashedString) all carry a custom
   * `toString()`, so an "empty" instance -- e.g. `new HashedString("")`, which `hashValue()`
   * leaves unhashed -- is rejected too.
   */
  private static isTypeOrmFindOperator(value: unknown): boolean {
    return (
      typeof value === "object" &&
      value !== null &&
      (value as Record<string, unknown>)["@instanceof"] ===
        Symbol.for("FindOperator")
    );
  }

  public static isPresent(value: unknown): boolean {
    if (value === undefined || value === null) {
      return false;
    }

    if (typeof value === "string") {
      return value.trim().length > 0;
    }

    if (typeof value === "object") {
      if (
        value instanceof QueryOperator ||
        CredentialGuard.isTypeOrmFindOperator(value) ||
        Array.isArray(value)
      ) {
        return false;
      }

      const toStringImpl: unknown = (value as { toString?: unknown }).toString;

      const hasCustomToString: boolean =
        typeof toStringImpl === "function" &&
        toStringImpl !== Object.prototype.toString;

      if (hasCustomToString) {
        return String(value).trim().length > 0;
      }

      /*
       * A populated plain object (such as a WebAuthn assertion payload) carries
       * properties to validate downstream; an empty `{}` carries nothing and
       * would be dropped by TypeORM if it ever reached a WHERE clause.
       */
      return Object.keys(value).length > 0;
    }

    return true;
  }

  /**
   * True when `value` is a non-empty plain string or an instance of `Email` —
   * never a query operator, plain object, array, or unrelated domain type.
   */
  public static isEmailValue(value: unknown): value is Email | string {
    if (typeof value === "string") {
      return value.trim().length > 0;
    }

    if (value instanceof Email) {
      return value.toString().trim().length > 0;
    }

    return false;
  }

  /**
   * True when `value` is a non-empty plain string or an instance of `ObjectID`.
   */
  public static isObjectIdValue(value: unknown): value is ObjectID | string {
    if (typeof value === "string") {
      return value.trim().length > 0;
    }

    if (value instanceof ObjectID) {
      return value.toString().trim().length > 0;
    }

    return false;
  }

  /**
   * True when `value` is a non-empty plain string or an instance of `HashedString`.
   */
  public static isPasswordValue(
    value: unknown,
  ): value is HashedString | string {
    if (typeof value === "string") {
      return value.trim().length > 0;
    }

    if (value instanceof HashedString) {
      return value.toString().trim().length > 0;
    }

    return false;
  }

  /**
   * True when `value` is a non-empty plain string.
   */
  public static isTextValue(value: unknown): value is string {
    return typeof value === "string" && value.trim().length > 0;
  }

  /**
   * Throws BadDataException unless the value is a non-empty Email or string.
   */
  public static assertEmailPresent(
    value: unknown,
    fieldLabel: string = "Email",
    message?: string | undefined,
  ): void {
    if (!this.isEmailValue(value)) {
      throw new BadDataException(message || `${fieldLabel} is required.`);
    }
  }

  /**
   * Throws BadDataException unless the value is a non-empty ObjectID or string.
   */
  public static assertObjectIdPresent(
    value: unknown,
    fieldLabel: string,
    message?: string | undefined,
  ): void {
    if (!this.isObjectIdValue(value)) {
      throw new BadDataException(message || `${fieldLabel} is required.`);
    }
  }

  /**
   * Throws BadDataException unless the value is a non-empty HashedString or string.
   */
  public static assertPasswordPresent(
    value: unknown,
    fieldLabel: string = "Password",
    message?: string | undefined,
  ): void {
    if (!this.isPasswordValue(value)) {
      throw new BadDataException(message || `${fieldLabel} is required.`);
    }
  }

  /**
   * Throws BadDataException unless the value is a non-empty plain string.
   */
  public static assertTextPresent(
    value: unknown,
    fieldLabel: string,
    message?: string | undefined,
  ): void {
    if (!this.isTextValue(value)) {
      throw new BadDataException(message || `${fieldLabel} is required.`);
    }
  }

  /**
   * Throws BadDataException unless the value is usable as a query predicate.
   *
   * `fieldLabel` is echoed to the caller, so keep it to the field's public name -- never
   * interpolate the value itself, which would turn the guard into an oracle.
   */
  public static assertPresent(
    value: unknown,
    fieldLabel: string,
    /*
     * What to say instead of "<label> is required." where a person meets
     * it - a link that lost its token says what to do next (#6836).
     */
    message?: string | undefined,
  ): void {
    if (!this.isPresent(value)) {
      throw new BadDataException(message || `${fieldLabel} is required.`);
    }
  }

  /**
   * Asserts every entry is present. Reports the first missing field so the error stays
   * deterministic regardless of which combination the caller omitted.
   */
  public static assertAllPresent(
    fields: Array<{
      value: unknown;
      label: string;
      message?: string | undefined;
    }>,
  ): void {
    for (const field of fields) {
      this.assertPresent(field.value, field.label, field.message);
    }
  }
}
