import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import { SCRUB_RULE_SENSITIVE_KEY_REGEX } from "Common/Types/Telemetry/ScrubRule";
import { getHintsOfKey } from "Common/Utils/Telemetry/ScrubBuiltInPatterns";

/*
 * A SESSION REPLAY'S FORM FIELDS, AND WHAT NAMES EACH ONE'S VALUE, ACROSS
 * THE CHUNKS OF ITS RECORDING (#11563).
 *
 * A session replay's form field is serialized with what names it - its
 * name, id, autocomplete and type, `<input name="phone">` - and what is
 * typed into it later is recorded as input events that name the field by
 * its node id alone: { source: 5, id, text }. The scrub reads such a text
 * under the field's names, as a log's value is read under its key
 * (#11501), so a Phone Number rule hides a national number typed into
 * `phone` and a Sensitive Attribute Keys rule what is typed into
 * `api_token`. The names were remembered for one walk, one chunk, and the
 * recorder closes a chunk on rrweb's checkout, its byte threshold or its
 * flush timer (BrowserRecorder's Chunker): a chunk the timer cut held input
 * events for fields its own snapshot never serialized, and read them alone.
 *
 * So a session's fields are remembered for the session: here, by node id,
 * each with the names that change what a rule reads under them - a name
 * that hints a type (getHintsOfKey) or looks secret - since no other name
 * changes what any rule hides. Shared between the ingest workers in Valkey
 * (replay:form-fields:<projectId>:<sessionId>, a hash of node id to its
 * names as JSON, for SESSION_SIDECAR_TTL_SECONDS as the session's other
 * sidecars are), and kept in this process too, for the few sessions read
 * last, so a moment Valkey cannot answer loses nothing it had.
 *
 * Bounded in memory: at most MAX_REMEMBERED_FORM_FIELDS fields a session,
 * each name at most MAX_NAMING_KEY_LENGTH characters, and in this process
 * at most MAX_REMEMBERED_SESSIONS sessions and MAX_FIELDS_IN_PROCESS fields
 * in all, the least lately read let go first. A chunk read before the one
 * that serialized its field - out of order, or on a worker that has not
 * heard of it - reads an input event alone, as it always did.
 */

// The most form fields a session remembers the names of: a page holds a few hundred at most.
export const MAX_REMEMBERED_FORM_FIELDS: number = 10_000;

// The longest name kept: a field's name is never a paragraph.
export const MAX_NAMING_KEY_LENGTH: number = 256;

// The most names a field is read under: its name, id, autocomplete and type.
const MAX_NAMES_A_FIELD: number = 4;

// The sessions, and the fields of all of them, this process keeps.
export const MAX_REMEMBERED_SESSIONS: number = 2_000;
export const MAX_FIELDS_IN_PROCESS: number = 100_000;

export const SESSION_FORM_FIELDS_KEY_PREFIX: string = "replay:form-fields:";

/*
 * As long as the session's other sidecars (SessionReplayIngestService's
 * SESSION_SIDECAR_TTL_SECONDS): the longest session, the finalizer's idle
 * window and the chunk store's staging time, so a late chunk still reads
 * its fields.
 */
export const SESSION_FORM_FIELDS_TTL_SECONDS: number = 6 * 60 * 60;

/*
 * Whether a name changes what a rule reads a value under it: it hints a
 * data type (a Phone Number rule reads a national number under `phone`),
 * or a Sensitive Attribute Keys rule's key pattern takes it (`password`).
 * A Custom Regex rule reads a text alike under any name.
 */
export function namesWhatARuleReads(name: string): boolean {
  return (
    name.length > 0 &&
    (getHintsOfKey(name).size > 0 || SCRUB_RULE_SENSITIVE_KEY_REGEX.test(name))
  );
}

/*
 * The form fields of one session's recording that a walk reads and adds
 * to: by node id, the names each one's value is read under. What a walk
 * adds is kept apart (takeAdded) to be remembered for the session, its
 * names that change what a rule reads alone.
 */
export class SessionReplayFormFieldNames {
  private readonly names: Map<number, ReadonlyArray<string>>;
  private added: Map<number, ReadonlyArray<string>> = new Map<
    number,
    ReadonlyArray<string>
  >();

  public constructor(
    known?: ReadonlyMap<number, ReadonlyArray<string>> | undefined,
  ) {
    this.names = new Map<number, ReadonlyArray<string>>(known || []);
  }

  public get(id: number): ReadonlyArray<string> | undefined {
    return this.names.get(id);
  }

  public get size(): number {
    return this.names.size;
  }

  /*
   * A field a walk serialized, and the names its value is read under -
   * within MAX_REMEMBERED_FORM_FIELDS for the session, a field seen again
   * always.
   */
  public remember(id: number, names: ReadonlyArray<string>): void {
    if (this.names.size >= MAX_REMEMBERED_FORM_FIELDS && !this.names.has(id)) {
      return;
    }

    this.names.set(id, names);

    const kept: Array<string> = names
      .filter(namesWhatARuleReads)
      .slice(0, MAX_NAMES_A_FIELD);

    if (kept.length > 0) {
      this.added.set(id, kept);
    }
  }

  // What was remembered since this was last asked, its names that change what a rule reads alone.
  public takeAdded(): Map<number, ReadonlyArray<string>> {
    const added: Map<number, ReadonlyArray<string>> = this.added;

    this.added = new Map<number, ReadonlyArray<string>>();

    return added;
  }
}

function keyOf(projectId: ObjectID | string, sessionId: string): string {
  return `${SESSION_FORM_FIELDS_KEY_PREFIX}${projectId.toString()}:${sessionId}`;
}

// A field's names as Valkey holds them, read back: a list of names, each a text within bounds.
function readNames(raw: string): ReadonlyArray<string> | null {
  try {
    const value: unknown = JSON.parse(raw);

    if (!Array.isArray(value)) {
      return null;
    }

    const names: Array<string> = value
      .filter((name: unknown): name is string => {
        return (
          typeof name === "string" &&
          name.length > 0 &&
          name.length <= MAX_NAMING_KEY_LENGTH
        );
      })
      .slice(0, MAX_NAMES_A_FIELD);

    return names.length > 0 ? names : null;
  } catch {
    return null;
  }
}

// A node id as Valkey holds it, read back: a whole number, or null.
function readNodeId(raw: string): number | null {
  const id: number = Number(raw);

  return Number.isSafeInteger(id) && id >= 0 && String(id) === raw ? id : null;
}

// An HGETALL read in a pipeline, as the HGETALL answered: the hash, or the error it threw.
function heldHash(reply: [Error | null, unknown]): Record<string, string> {
  if (reply[0]) {
    throw reply[0];
  }

  const hash: unknown = reply[1];

  return hash && typeof hash === "object" && !Array.isArray(hash)
    ? (hash as Record<string, string>)
    : {};
}

export default class SessionReplayFormFields {
  // This process's sessions, the one read last at the end, and how many fields they hold in all.
  private static readonly inProcess: Map<
    string,
    Map<number, ReadonlyArray<string>>
  > = new Map<string, Map<number, ReadonlyArray<string>>>();
  private static fieldsInProcess: number = 0;

  // The Valkey client to remember in, or null when it cannot answer.
  private static usableClient(
    client: ClientType | null | undefined,
  ): ClientType | null {
    if (client !== undefined) {
      return client;
    }

    const shared: ClientType | null = Redis.getClient();

    return shared && Redis.isConnected() ? shared : null;
  }

  // A session's fields this process holds, read last now.
  private static readInProcess(
    key: string,
  ): Map<number, ReadonlyArray<string>> | undefined {
    const fields: Map<number, ReadonlyArray<string>> | undefined =
      this.inProcess.get(key);

    if (fields) {
      this.inProcess.delete(key);
      this.inProcess.set(key, fields);
    }

    return fields;
  }

  // A session's fields kept in this process, within its bounds: the sessions read least lately let go.
  private static keepInProcess(
    key: string,
    fields: Map<number, ReadonlyArray<string>>,
  ): void {
    const known: Map<number, ReadonlyArray<string>> | undefined =
      this.inProcess.get(key);

    if (known) {
      this.fieldsInProcess -= known.size;
      this.inProcess.delete(key);
    }

    this.inProcess.set(key, fields);
    this.fieldsInProcess += fields.size;

    for (const [oldest, oldestFields] of this.inProcess) {
      if (
        (this.inProcess.size <= MAX_REMEMBERED_SESSIONS &&
          this.fieldsInProcess <= MAX_FIELDS_IN_PROCESS) ||
        oldest === key
      ) {
        break;
      }

      this.inProcess.delete(oldest);
      this.fieldsInProcess -= oldestFields.size;
    }
  }

  // The Valkey key a session's fields are held under: a hash of node id to names.
  public static keyFor(
    projectId: ObjectID | string,
    sessionId: string,
  ): string {
    return keyOf(projectId, sessionId);
  }

  /*
   * A session's fields as it is read: what Valkey holds of it, and what
   * this process holds that Valkey did not answer with - a moment it could
   * not be reached. Never throws: a field not read is an input event read
   * alone, as before.
   */
  public static async load(data: {
    projectId: ObjectID | string;
    sessionId: string;
    // Stands in for the shared client in a test; null for none.
    client?: ClientType | null | undefined;
    /*
     * HGETALL(keyFor(projectId, sessionId))'s reply, when the caller read
     * it with other reads in one pipeline (the ingest worker, #12294):
     * [error, answer], read in its place.
     */
    held?: [Error | null, unknown] | undefined;
  }): Promise<SessionReplayFormFieldNames> {
    const key: string = keyOf(data.projectId, data.sessionId);
    const fields: Map<number, ReadonlyArray<string>> = new Map<
      number,
      ReadonlyArray<string>
    >(this.readInProcess(key) || []);
    const client: ClientType | null = data.held
      ? null
      : this.usableClient(data.client);

    if (data.held || client) {
      try {
        const held: Record<string, string> = data.held
          ? heldHash(data.held)
          : await client!.hgetall(key);

        for (const field of Object.keys(held)) {
          const id: number | null = readNodeId(field);
          const names: ReadonlyArray<string> | null = readNames(held[field]!);

          if (
            id !== null &&
            names !== null &&
            (fields.size < MAX_REMEMBERED_FORM_FIELDS || fields.has(id))
          ) {
            fields.set(id, names);
          }
        }
      } catch (error: unknown) {
        logger.warn(
          `SessionReplayFormFields: could not read the form fields of session ${data.sessionId}`,
        );
        logger.warn(error);
      }
    }

    this.keepInProcess(key, fields);

    return new SessionReplayFormFieldNames(fields);
  }

  /*
   * What a walk added to a session's fields, remembered for the session:
   * in this process, and in Valkey for every worker, for as long as its
   * other sidecars. Never throws.
   */
  public static async save(data: {
    projectId: ObjectID | string;
    sessionId: string;
    names: SessionReplayFormFieldNames;
    client?: ClientType | null | undefined;
  }): Promise<void> {
    const added: Map<number, ReadonlyArray<string>> = data.names.takeAdded();

    if (added.size === 0) {
      return;
    }

    const key: string = keyOf(data.projectId, data.sessionId);
    const fields: Map<number, ReadonlyArray<string>> = new Map<
      number,
      ReadonlyArray<string>
    >(this.readInProcess(key) || []);
    const toHold: Record<string, string> = {};

    for (const [id, names] of added) {
      if (fields.size >= MAX_REMEMBERED_FORM_FIELDS && !fields.has(id)) {
        continue;
      }

      fields.set(id, names);
      toHold[String(id)] = JSON.stringify(names);
    }

    this.keepInProcess(key, fields);

    const client: ClientType | null = this.usableClient(data.client);

    if (!client || Object.keys(toHold).length === 0) {
      return;
    }

    try {
      await client
        .multi()
        .hset(key, toHold)
        .expire(key, SESSION_FORM_FIELDS_TTL_SECONDS)
        .exec();
    } catch (error: unknown) {
      logger.warn(
        `SessionReplayFormFields: could not remember the form fields of session ${data.sessionId}`,
      );
      logger.warn(error);
    }
  }

  // This process's sessions let go of: a test's fresh start.
  public static forgetInProcess(): void {
    this.inProcess.clear();
    this.fieldsInProcess = 0;
  }

  // How many sessions and fields this process holds: what its bounds are held to.
  public static inProcessSize(): { sessions: number; fields: number } {
    return { sessions: this.inProcess.size, fields: this.fieldsInProcess };
  }
}
