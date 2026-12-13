import { JSONObject, JSONValue } from "../../../Types/JSON";
import { isSensitiveLogKey, REDACTED } from "../LogRedaction";

/*
 * Credential stripping for monitor ingest payloads.
 *
 * https://github.com/OneUptime/oneuptime/issues/3360
 *
 * The infrastructure agent authenticates by putting the monitor's
 * `serverMonitorSecretKey` in BOTH the ingest URL and the JSON body
 * (`ServerMonitorReport.SecretKey`, `json:"secretKey"`). The URL copy is
 * transient. The body copy is not: the deserialized body becomes
 * `dataToProcess`, and `dataToProcess` is written verbatim to three places
 * that a read-only principal can select from:
 *
 *   - `MonitorLog.logBody` (ClickHouse, `Permission.Viewer` readable),
 *   - `Monitor.serverMonitorResponse` (Postgres jsonb, `Viewer` readable),
 *   - `MonitorProbe.lastMonitoringLog`.
 *
 * So the shared secret that authenticates every agent in the project sat at
 * rest, in plaintext, behind the lowest privilege OneUptime grants. Rotating
 * did not help: the replacement re-entered the payload on the very next beat.
 *
 * Two entry points, because the two sinks want different things:
 *
 *   - `stripAgentCredentials` DELETES the key. It runs at the ingest boundary,
 *     before `dataToProcess` exists, so the secret never reaches any sink and
 *     never enters the process's monitor-evaluation state at all. Deleting
 *     rather than masking keeps `Monitor.serverMonitorResponse` faithful to
 *     the `ServerMonitorResponse` interface, which declares no `secretKey`.
 *
 *   - `redactForPersistence` MASKS the value with `[REDACTED]`. It is the
 *     first pass of `MonitorRecordEvidence.redactCheck`, which cuts every copy
 *     of a check a reader can see (`logBody`, a status change's log, an
 *     incident's or an alert's raw check). Masking is the better choice there
 *     because those copies are diagnostic records: an operator debugging an
 *     API monitor wants to see THAT an `Authorization` header was sent without
 *     seeing what it was. It is also the net underneath the boundary strip —
 *     it applies to every monitor type and every future payload field, so a
 *     credential added to some other ingest path does not silently start
 *     accumulating in ClickHouse.
 *
 * What counts as a credential is delegated to `isSensitiveLogKey`, the same
 * deny-by-default classifier the logger uses, so there is one list to keep
 * current rather than two. It is structural only (decided by key name), and
 * runs over the whole payload: OneUptime's own fields as much as what the
 * monitored system sent. The rules that read a body's text and its personal
 * data - the ones an incident's evidence is cut by - are
 * MonitorEvidenceRedaction's, and `redactCheck` applies them after this, to
 * the parts of a check that came from outside: they would read OneUptime's
 * own field names (`sessionCount`, an attribute's `key`) as personal data.
 * https://github.com/OneUptime/oneuptime/issues/6341
 */

// Deep enough for any real ingest payload, shallow enough to bound the walk.
const MAX_DEPTH: number = 12;

type WalkFunction = (
  value: JSONValue,
  drop: boolean,
  depth: number,
) => JSONValue;

/*
 * One walker, two behaviours. `drop` picks whether a sensitive key is removed
 * from its parent object or kept with its value replaced.
 *
 * Always returns a new object/array rather than mutating in place. The ingest
 * caller hands us an object it is about to keep using, and `MonitorLogUtil`
 * hands us a payload that is still being read by the criteria evaluator — so
 * mutating the input would change what the monitor evaluates, not just what
 * gets stored.
 */
const walk: WalkFunction = (
  value: JSONValue,
  drop: boolean,
  depth: number,
): JSONValue => {
  /*
   * Past the depth ceiling we cannot keep vouching for what is nested below,
   * and a payload that deep is not something a monitor legitimately reports.
   * Drop the subtree instead of passing it through unredacted.
   */
  if (depth > MAX_DEPTH) {
    return null;
  }

  if (value === null || value === undefined) {
    return value;
  }

  if (Array.isArray(value)) {
    return value.map((item: JSONValue) => {
      return walk(item, drop, depth + 1);
    });
  }

  /*
   * Dates and ObjectIDs survive the JSON round-trip as strings, but callers
   * may hand us live instances (the ingest boundary runs before
   * `JSON.stringify`). Anything that is not a plain object is a leaf.
   */
  if (
    typeof value !== "object" ||
    Object.getPrototypeOf(value) !== Object.prototype
  ) {
    return value;
  }

  const source: JSONObject = value as JSONObject;
  const result: JSONObject = {};

  for (const key of Object.keys(source)) {
    const child: JSONValue = source[key] as JSONValue;

    if (isSensitiveLogKey(key, child)) {
      if (drop) {
        continue;
      }

      result[key] = REDACTED;
      continue;
    }

    result[key] = walk(child, drop, depth + 1);
  }

  return result;
};

export type StripAgentCredentialsFunction = <T>(payload: T) => T;

/*
 * Ingest boundary. Removes agent-supplied credentials from a freshly
 * deserialized payload so the secret never becomes part of `dataToProcess`.
 *
 * Generic over the payload type because the caller immediately treats the
 * result as its declared interface (`ServerMonitorResponse` and friends) —
 * none of which declare a credential field, so removing one cannot invalidate
 * the type.
 */
export const stripAgentCredentials: StripAgentCredentialsFunction = <T>(
  payload: T,
): T => {
  if (payload === null || payload === undefined) {
    return payload;
  }

  return walk(payload as JSONValue, true, 0) as T;
};

export type RedactForPersistenceFunction = (payload: JSONValue) => JSONValue;

/*
 * Storage boundary. Masks credentials in a copy of a check that is about to
 * be kept (MonitorRecordEvidence.redactCheck, which goes on to the evidence
 * rules).
 */
export const redactForPersistence: RedactForPersistenceFunction = (
  payload: JSONValue,
): JSONValue => {
  if (payload === null || payload === undefined) {
    return payload;
  }

  return walk(payload, false, 0);
};

export type RedactMonitorSecretFunction = <T>(
  payload: T,
  secret: string | null | undefined,
) => T;

/*
 * Value boundary. Masks every textual occurrence of ONE monitor's own secret
 * key inside an ingest payload.
 *
 * The two walkers above are structural: they decide by key name, which is the
 * right test when a credential arrives as its own field (`secretKey`). The
 * incoming-email path has the other shape. There the secret is not a field at
 * all -- it is baked into a value that is otherwise legitimate evidence.
 * `MonitorService` mints `incomingEmailSecretKey`, and
 * `SendGridInboundProvider.generateMonitorEmailAddress` turns it into the
 * monitor's ingest address, `monitor-{secretKey}@{inboundDomain}`. The address
 * IS the credential -- `extractSecretKeyFromEmail` parses the key straight back
 * out of it -- so everything that quotes the recipient quotes the key:
 * `emailTo`, the `To:` header, and the `Received:` / `Delivered-To:` headers a
 * relay adds on the way in.
 *
 * No key name marks any of those as sensitive, and none of them can simply be
 * dropped. `IncomingEmailCriteria` evaluates `emailTo` for the "Email to"
 * check, and mail that reaches the monitor through an alias or a forwarding
 * rule carries a genuinely different -- and genuinely interesting -- recipient.
 * So this masks the secret substring and leaves the rest of the value intact:
 * domain, alias and relay chain all survive, and a filter written against them
 * keeps matching.
 *
 * Matching is case-insensitive because the key is a UUID that reaches us
 * through address normalisation (`extractEmailAddress` lowercases) and through
 * relay headers that preserve whatever case the sender happened to use.
 */

/*
 * A secret shorter than this is not a key we minted -- `ObjectID.generate()`
 * returns a 36-character UUID. Sweeping for a short string would mask ordinary
 * text that merely contains it, destroying the evidence this is trying to keep
 * readable, so treat it as nothing to do rather than over-redact.
 */
const MIN_SWEEPABLE_SECRET_LENGTH: number = 8;

/*
 * A text in lower case, one character at a time, and where each unit of that
 * lower case came from: the character it is part of begins at `starts[i]` in
 * the text and ends at `ends[i]`. A match found in the lower case is cut from
 * the text through these, so exactly the characters that matched are cut.
 *
 * Both are `null` when the lower case is the text's own, place for place:
 * when the whole text's `toLowerCase` is as long as the text (no character
 * lower-cases to fewer units than it has, so then none lower-cases to more)
 * and the text has no `Σ`, the one character that call lower-cases by what
 * follows it.
 */
type LowerCaseText = {
  text: string;
  starts: Array<number> | null;
  ends: Array<number> | null;
};

type LowerCaseEachCharacterFunction = (text: string) => LowerCaseText;

const lowerCaseEachCharacter: LowerCaseEachCharacterFunction = (
  text: string,
): LowerCaseText => {
  const whole: string = text.toLowerCase();

  if (whole.length === text.length && !text.includes("Σ")) {
    return { text: whole, starts: null, ends: null };
  }

  let lowered: string = "";
  const starts: Array<number> = [];
  const ends: Array<number> = [];
  let start: number = 0;

  for (const character of text) {
    const lower: string = character.toLowerCase();
    const end: number = start + character.length;

    for (let unit: number = 0; unit < lower.length; unit++) {
      starts.push(start);
      ends.push(end);
    }

    lowered += lower;
    start = end;
  }

  return { text: lowered, starts: starts, ends: ends };
};

type ReplaceAllInsensitiveFunction = (
  haystack: string,
  needle: string,
) => string;

/*
 * Case-insensitive replace-all done by scan rather than by `RegExp`, so a
 * secret that happens to contain regex metacharacters needs no escaping and
 * cannot alter the pattern. Finds the needle case-insensitively and cuts
 * exactly the characters it matched, so the text around it keeps its own
 * characters and casing.
 */
const replaceAllInsensitive: ReplaceAllInsensitiveFunction = (
  haystack: string,
  needle: string,
): string => {
  const lowered: LowerCaseText = lowerCaseEachCharacter(haystack);
  const lowerNeedle: string = lowerCaseEachCharacter(needle).text;

  let result: string = "";
  let cursor: number = 0;
  let index: number = lowered.text.indexOf(lowerNeedle);

  while (index !== -1) {
    const end: number = index + lowerNeedle.length;
    // A match may begin in the character the one before it ended in.
    const start: number = Math.max(lowered.starts?.[index] ?? index, cursor);

    result += haystack.slice(cursor, start) + REDACTED;
    cursor = lowered.ends?.[end - 1] ?? end;
    index = lowered.text.indexOf(lowerNeedle, end);
  }

  return result + haystack.slice(cursor);
};

/*
 * Rewrites one string. `sweep` applies it to every string -- and every object
 * key -- in a payload, so the two value boundaries below share one walk.
 */
type RedactTextFunction = (text: string) => string;

type SweepFunction = (
  value: JSONValue,
  redactText: RedactTextFunction,
  depth: number,
) => JSONValue;

const sweep: SweepFunction = (
  value: JSONValue,
  redactText: RedactTextFunction,
  depth: number,
): JSONValue => {
  // Same reasoning as `walk`: below the ceiling we cannot vouch for the value.
  if (depth > MAX_DEPTH) {
    return null;
  }

  if (value === null || value === undefined) {
    return value;
  }

  if (typeof value === "string") {
    return redactText(value);
  }

  if (Array.isArray(value)) {
    return value.map((item: JSONValue) => {
      return sweep(item, redactText, depth + 1);
    });
  }

  /*
   * Leaf. Dates and ObjectIDs land here as live instances on the ingest side;
   * neither can carry the secret as text, so they pass through untouched.
   */
  if (
    typeof value !== "object" ||
    Object.getPrototypeOf(value) !== Object.prototype
  ) {
    return value;
  }

  const source: JSONObject = value as JSONObject;
  const result: JSONObject = {};

  /*
   * Keys are swept too. `emailHeaders` is a `Dictionary<string>` built from
   * whatever header names the relay sent, so a key is no more trustworthy than
   * a value -- and a redacted key still serialises into the stored jsonb.
   */
  for (const key of Object.keys(source)) {
    result[redactText(key)] = sweep(
      source[key] as JSONValue,
      redactText,
      depth + 1,
    );
  }

  return result;
};

/*
 * Generic over the payload type for the same reason as `stripAgentCredentials`:
 * the caller goes on treating the result as its declared interface. Masking
 * only ever rewrites strings in place, so every field keeps its declared type.
 */
export const redactMonitorSecret: RedactMonitorSecretFunction = <T>(
  payload: T,
  secret: string | null | undefined,
): T => {
  if (payload === null || payload === undefined) {
    return payload;
  }

  if (
    typeof secret !== "string" ||
    secret.length < MIN_SWEEPABLE_SECRET_LENGTH
  ) {
    return payload;
  }

  return sweep(
    payload as JSONValue,
    (text: string): string => {
      return replaceAllInsensitive(text, secret);
    },
    0,
  ) as T;
};

export type RedactMonitorEmailAddressFunction = <T>(
  payload: T,
  address: {
    localPart: string | null | undefined;
    domain: string | null | undefined;
  },
) => T;

// Characters that can sit inside an email local part (RFC 5322 atext, roughly).
const LOCAL_PART_CHARACTER: RegExp = /[a-z0-9!#$%&'*+/=?^_`{|}~.-]/i;

type ReplaceAddressLocalPartFunction = (
  haystack: string,
  needle: string,
  lowerLocalPartLength: number,
) => string;

/*
 * Masks the local part of every whole-address occurrence of `needle`
 * (`localPart@domain`, or `localPart@` when the domain is unknown), keeping
 * the `@domain` after it. "Whole" means the match does not start in the middle
 * of a longer local part: with a custom name of `backups`,
 * `nightly-backups@...` is a different mailbox and is left alone. Found
 * case-insensitively, as `replaceAllInsensitive` finds a key, so exactly the
 * characters of the local part that matched are masked;
 * `lowerLocalPartLength` is how long the local part is in lower case.
 */
const replaceAddressLocalPart: ReplaceAddressLocalPartFunction = (
  haystack: string,
  needle: string,
  lowerLocalPartLength: number,
): string => {
  const lowered: LowerCaseText = lowerCaseEachCharacter(haystack);
  const lowerNeedle: string = lowerCaseEachCharacter(needle).text;

  let result: string = "";
  let cursor: number = 0;
  let index: number = lowered.text.indexOf(lowerNeedle);

  while (index !== -1) {
    const start: number = lowered.starts?.[index] ?? index;
    const previous: string | undefined =
      start > 0 ? haystack.charAt(start - 1) : undefined;

    const isWholeAddress: boolean =
      previous === undefined || !LOCAL_PART_CHARACTER.test(previous);

    // `start >= cursor`: never start a match inside one already masked.
    if (isWholeAddress && start >= cursor) {
      const localPartEnd: number = index + lowerLocalPartLength;

      result += haystack.slice(cursor, start) + REDACTED;
      cursor = lowered.ends?.[localPartEnd - 1] ?? localPartEnd;
    }

    index = lowered.text.indexOf(lowerNeedle, index + 1);
  }

  return result + haystack.slice(cursor);
};

/*
 * Value boundary for a CUSTOM incoming-email address.
 *
 * A monitor with a custom address (`Monitor.incomingEmailCustomLocalPart`)
 * receives mail at `{name}@{inboundDomain}` instead of the generated
 * `monitor-{secretKey}@` one, so the name plays the part the secret key plays
 * above: whoever reads it can mail the monitor. The same copies of the
 * recipient -- `emailTo`, `To:`, `Delivered-To:`, `Received:` -- would carry
 * it into columns read-only principals can select.
 *
 * Unlike a secret key, a custom name is an ordinary word ("backups"), so
 * sweeping for it as a bare substring would mangle subjects, bodies and --
 * worse -- the sender's own address (`backups@acme.example` is evidence, and
 * the "Email from" criteria read it). So this masks only the name where it is
 * the local part of the monitor's own address on the inbound domain, and
 * keeps `@domain`: `[REDACTED]@inbound.example.com`.
 *
 * If the domain is unknown it falls back to masking `{name}@` on any domain.
 * That over-redacts, which is the safe direction for a credential.
 */
export const redactMonitorEmailAddress: RedactMonitorEmailAddressFunction = <T>(
  payload: T,
  address: {
    localPart: string | null | undefined;
    domain: string | null | undefined;
  },
): T => {
  if (payload === null || payload === undefined) {
    return payload;
  }

  if (typeof address.localPart !== "string" || !address.localPart) {
    return payload;
  }

  const localPart: string = address.localPart;
  const needle: string = address.domain
    ? `${localPart}@${address.domain}`
    : `${localPart}@`;
  const lowerLocalPartLength: number =
    lowerCaseEachCharacter(localPart).text.length;

  return sweep(
    payload as JSONValue,
    (text: string): string => {
      return replaceAddressLocalPart(text, needle, lowerLocalPartLength);
    },
    0,
  ) as T;
};

export type RedactGeneratedInboundAddressKeysFunction = <T>(
  payload: T,
  prefixes: ReadonlyArray<string>,
) => T;

const UUID_TEXT: string =
  "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";

/*
 * Value boundary for the OTHER generated addresses on the inbound email
 * domain: `monitor-{key}@` (Incoming Email monitors) and `workflow-{key}@`
 * (a workflow's Incoming Email trigger).
 *
 * One email can be sent to several of them at once - a monitor in To and a
 * workflow in Cc - and each receiver keeps a copy of the whole email. The
 * value boundaries above mask the receiver's OWN address only, so without
 * this a monitor's stored email would carry a workflow's address, and a
 * workflow's run would carry a monitor's, to people who may read the one but
 * not the other. Generated keys have a fixed shape - a prefix and a whole
 * UUID - so they are found by it, whoever they belong to; the prefix and the
 * domain are kept, as with the receiver's own key.
 */
export const redactGeneratedInboundAddressKeys: RedactGeneratedInboundAddressKeysFunction =
  <T>(payload: T, prefixes: ReadonlyArray<string>): T => {
    if (payload === null || payload === undefined || prefixes.length === 0) {
      return payload;
    }

    const pattern: RegExp = new RegExp(
      `\\b(${prefixes.join("|")})-${UUID_TEXT}\\b`,
      "gi",
    );

    return sweep(
      payload as JSONValue,
      (text: string): string => {
        return text.replace(pattern, `$1-${REDACTED}`);
      },
      0,
    ) as T;
  };

export default {
  stripAgentCredentials,
  redactForPersistence,
  redactMonitorSecret,
  redactMonitorEmailAddress,
  redactGeneratedInboundAddressKeys,
};
