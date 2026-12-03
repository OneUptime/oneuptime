/*
 * A VALUE'S JSON TEXT, A PIECE AT A TIME (#12303).
 *
 * JSON.stringify writes a value's whole text in one call, which is how a
 * probe used to send its uploads. A large vCenter's or XCP-ng pool's
 * collection is up to 48 MiB of JSON: one call held the probe's only event
 * loop for a few hundred milliseconds, and the text itself, then a Buffer
 * copied from it, held twice the report in memory at once. Every check the
 * probe was timing meanwhile looked slower than it was.
 *
 * JsonTextPieces.of hands the same text out in pieces, in order: joined,
 * they are JSON.stringify's text, character for character. Each piece is
 * JSON.stringify's own text of a part of the value of at most
 * JSON_TEXT_PIECE_VALUES values (or the punctuation and member names
 * between such parts), so no piece takes JSON.stringify more than about a
 * millisecond, however large the value. Whoever reads the pieces can let
 * the event loop go on between them, and keep only those not yet sent
 * (ProbeUploadBody).
 *
 * JSON.stringify's rules are followed where the pieces split a value up: a
 * member whose value is undefined, a function or a symbol is left out of
 * its object, and such an element is null in its array; an object with a
 * toJSON method, and a boxed primitive, is written whole, as JSON.stringify
 * writes it, and left out (or null) when it writes itself as nothing; a
 * circular structure throws.
 */

// The most JSON values one piece is JSON.stringify's text of.
export const JSON_TEXT_PIECE_VALUES: number = 2000;

type Container = Array<unknown> | Record<string, unknown>;

const NO_JSON_TEXT_MESSAGE: string =
  "Undefined, a function or a symbol has no JSON text to upload.";

// Whether JSON.stringify leaves `value` out of an object (null in an array).
function isSkipped(value: unknown): boolean {
  return (
    value === undefined ||
    typeof value === "function" ||
    typeof value === "symbol"
  );
}

// An object or array the pieces may split up: no toJSON, no boxed primitive.
function isContainer(value: unknown): value is Container {
  if (value === null || typeof value !== "object") {
    return false;
  }

  if (typeof (value as { toJSON?: unknown }).toJSON === "function") {
    return false;
  }

  return !(
    value instanceof String ||
    value instanceof Number ||
    value instanceof Boolean
  );
}

/*
 * Whether `value` holds more than `most` values, itself included: counted
 * no further than one past `most`.
 */
function holdsMoreThan(value: unknown, most: number): boolean {
  let counted: number = 0;
  const toCount: Array<unknown> = [value];

  while (toCount.length > 0) {
    const next: unknown = toCount.pop();
    counted++;

    if (counted > most) {
      return true;
    }

    if (!isContainer(next)) {
      continue;
    }

    if (Array.isArray(next)) {
      for (const element of next) {
        toCount.push(element);
      }
      continue;
    }

    for (const key of Object.keys(next)) {
      toCount.push(next[key]);
    }
  }

  return false;
}

// Whether `value` is split into pieces of its own, or written in one.
function isSplit(value: unknown, mostValuesInAPiece: number): boolean {
  return isContainer(value) && holdsMoreThan(value, mostValuesInAPiece);
}

/*
 * The pieces of a container that holds more than a piece may (isSplit):
 * its punctuation and member names, each part small enough written whole
 * after the name it is the value of, and each other part split up in turn.
 */
function* piecesOf(
  value: Container,
  mostValuesInAPiece: number,
  ancestors: Set<Container>,
): Generator<string, void, undefined> {
  if (ancestors.has(value)) {
    throw new TypeError("Converting circular structure to JSON");
  }

  ancestors.add(value);

  if (Array.isArray(value)) {
    yield "[";

    for (let index: number = 0; index < value.length; index++) {
      const comma: string = index > 0 ? "," : "";
      const element: unknown = value[index];

      if (isSplit(element, mostValuesInAPiece)) {
        if (comma) {
          yield comma;
        }

        yield* piecesOf(element as Container, mostValuesInAPiece, ancestors);
        continue;
      }

      // Undefined, a function, a symbol, or what writes itself as nothing.
      const text: string | undefined = isSkipped(element)
        ? undefined
        : JSON.stringify(element);

      yield `${comma}${text === undefined ? "null" : text}`;
    }

    yield "]";
  } else {
    yield "{";

    let isFirst: boolean = true;

    for (const key of Object.keys(value)) {
      const member: unknown = value[key];

      if (isSkipped(member)) {
        continue;
      }

      const name: string = `${isFirst ? "" : ","}${JSON.stringify(key)}:`;

      if (isSplit(member, mostValuesInAPiece)) {
        isFirst = false;
        yield name;
        yield* piecesOf(member as Container, mostValuesInAPiece, ancestors);
        continue;
      }

      const text: string | undefined = JSON.stringify(member);

      // A member whose toJSON writes it as nothing is left out.
      if (text === undefined) {
        continue;
      }

      isFirst = false;
      yield `${name}${text}`;
    }

    yield "}";
  }

  ancestors.delete(value);
}

function* rootPiecesOf(
  value: unknown,
  mostValuesInAPiece: number,
): Generator<string, void, undefined> {
  if (isSplit(value, mostValuesInAPiece)) {
    yield* piecesOf(value as Container, mostValuesInAPiece, new Set());
    return;
  }

  const text: string | undefined = JSON.stringify(value);

  if (text === undefined) {
    throw new TypeError(NO_JSON_TEXT_MESSAGE);
  }

  yield text;
}

export default class JsonTextPieces {
  /*
   * JSON.stringify(value)'s text, in pieces (see above). `value` is what a
   * probe uploads: an object or an array. A value JSON.stringify writes no
   * text for (undefined, a function, a symbol) is refused.
   */
  public static of(
    value: unknown,
    mostValuesInAPiece: number = JSON_TEXT_PIECE_VALUES,
  ): Generator<string, void, undefined> {
    if (isSkipped(value)) {
      throw new TypeError(NO_JSON_TEXT_MESSAGE);
    }

    return rootPiecesOf(value, Math.max(1, mostValuesInAPiece));
  }
}
