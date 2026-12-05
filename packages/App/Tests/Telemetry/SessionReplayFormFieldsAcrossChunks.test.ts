import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import LogScrubRule from "Common/Models/DatabaseModels/LogScrubRule";
import { ClientType } from "Common/Server/Infrastructure/Redis";
import { compileScrubRule } from "Common/Server/Utils/Telemetry/ScrubEngine/CompiledScrubRule";
import LogScrubAction from "Common/Types/Log/LogScrubAction";
import LogScrubPatternType from "Common/Types/Log/LogScrubPatternType";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { FastestRun, fastestRunAsync } from "Common/Tests/Helpers/FastestRun";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import logger from "Common/Server/Utils/Logger";
import SessionReplayScrubService, {
  CompiledScrubRule,
  SessionReplayScrubResult,
} from "../../FeatureSet/Telemetry/Services/SessionReplayScrubService";
import SessionReplayFormFields, {
  MAX_FIELDS_IN_PROCESS,
  MAX_REMEMBERED_FORM_FIELDS,
  MAX_REMEMBERED_SESSIONS,
  namesWhatARuleReads,
  SESSION_FORM_FIELDS_KEY_PREFIX,
  SESSION_FORM_FIELDS_TTL_SECONDS,
  SessionReplayFormFieldNames,
} from "../../FeatureSet/Telemetry/Utils/SessionReplayFormFields";

/*
 * ---------------------------------------------------------------------------
 * A SESSION REPLAY'S INPUT EVENT IN A LATER CHUNK THAN ITS FIELD'S SNAPSHOT
 * IS READ UNDER THE FIELD'S NAMES (#11563).
 *
 * rrweb records what is typed into a form field as input events that name
 * the field by its node id alone, { source: 5, id, text }, while the
 * field's names - `<input name="phone">`, `type="password"` - sit in its
 * serialized node. The scrub read an input event under those names only in
 * the walk that saw the node, one chunk; and the recorder's flush timer
 * cuts a chunk anywhere, so a later chunk's input events were read alone: a
 * national number typed into `phone`, a password typed into a password
 * field, kept there while the snapshot's chunk hid the same field's value.
 * Now a session's fields are remembered for the session - in this process
 * and in Valkey, for every ingest worker - and each chunk's walk reads its
 * input events under them.
 * ---------------------------------------------------------------------------
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0193b0a1-0000-7000-8000-000000a11563",
);
const SESSION_ID: string = "5e55".repeat(8);

const REDACTED: string = "[REDACTED]";

// A national number in its groups: the Phone Number rule's own pattern keeps it, its field's name does not.
const NATIONAL_PHONE: string = "020 3123 4567";

function ruleOf(patternType: LogScrubPatternType): CompiledScrubRule {
  const rule: LogScrubRule = new LogScrubRule();
  rule.projectId = PROJECT_ID;
  rule.patternType = patternType;
  rule.scrubAction = LogScrubAction.Redact;

  const compiled: CompiledScrubRule | null = compileScrubRule(rule);

  if (!compiled) {
    throw new Error(`No rule of ${patternType}.`);
  }

  return compiled;
}

const PHONE: CompiledScrubRule = ruleOf(LogScrubPatternType.PhoneNumber);
const SENSITIVE_KEYS: CompiledScrubRule = ruleOf(
  LogScrubPatternType.SensitiveKeys,
);
const RULES: Array<CompiledScrubRule> = [PHONE, SENSITIVE_KEYS];

interface Field {
  id: number;
  attributes: JSONObject;
}

// A chunk that opens with a FullSnapshot of a form holding these fields.
function snapshotChunk(fields: Array<Field>): Array<JSONValue> {
  return [
    {
      type: 2,
      timestamp: 1_732_780_800_000,
      data: {
        node: {
          type: 0,
          id: 1,
          childNodes: [
            {
              type: 2,
              tagName: "form",
              id: 2,
              attributes: {},
              childNodes: fields.map((field: Field): JSONObject => {
                return {
                  type: 2,
                  tagName: "input",
                  id: field.id,
                  attributes: field.attributes,
                  childNodes: [],
                };
              }),
            },
          ],
        },
        initialOffset: { left: 0, top: 0 },
      },
    },
  ];
}

// A chunk the recorder's timer cut: what was typed, by node id alone.
function inputChunk(typed: Array<[number, string]>): Array<JSONValue> {
  return typed.map(([id, text]: [number, string]): JSONValue => {
    return {
      type: 3,
      timestamp: 1_732_780_816_000,
      data: { source: 5, id, text, isChecked: false },
    };
  });
}

function textsOf(chunk: Array<JSONValue>): Array<JSONValue | undefined> {
  return chunk.map((event: JSONValue): JSONValue | undefined => {
    return ((event as JSONObject)["data"] as JSONObject)["text"];
  });
}

async function scrub(
  chunk: Array<JSONValue>,
  names?: SessionReplayFormFieldNames | undefined,
): Promise<void> {
  const result: SessionReplayScrubResult =
    await SessionReplayScrubService.scrubEvents(chunk, RULES, names);

  expect(result.isComplete).toBe(true);
}

const FORM: Array<Field> = [
  { id: 10, attributes: { name: "phone", value: "" } },
  { id: 11, attributes: { type: "password", name: "pw", value: "" } },
  { id: 12, attributes: { name: "q", value: "" } },
];

const TYPED: Array<[number, string]> = [
  [10, NATIONAL_PHONE],
  [11, "correct horse"],
  [12, NATIONAL_PHONE],
];

// A Valkey client in memory: a hash a key, and what each call was asked.
function fakeValkey(): {
  client: ClientType;
  hashes: Map<string, Record<string, string>>;
  expiries: Map<string, number>;
} {
  const hashes: Map<string, Record<string, string>> = new Map<
    string,
    Record<string, string>
  >();
  const expiries: Map<string, number> = new Map<string, number>();
  const client: unknown = {
    hgetall: async (key: string): Promise<Record<string, string>> => {
      return { ...(hashes.get(key) || {}) };
    },
    multi: (): unknown => {
      const steps: Array<() => void> = [];
      const chain: Record<string, unknown> = {
        hset: (key: string, fields: Record<string, string>): unknown => {
          steps.push((): void => {
            hashes.set(key, { ...(hashes.get(key) || {}), ...fields });
          });
          return chain;
        },
        expire: (key: string, seconds: number): unknown => {
          steps.push((): void => {
            expiries.set(key, seconds);
          });
          return chain;
        },
        exec: async (): Promise<Array<unknown>> => {
          for (const step of steps) {
            step();
          }
          return [];
        },
      };
      return chain;
    },
  };

  return { client: client as ClientType, hashes, expiries };
}

// A Valkey client that cannot answer: every call fails.
function brokenValkey(): ClientType {
  const fail: () => Promise<never> = (): Promise<never> => {
    return Promise.reject(new Error("Connection is closed."));
  };

  return {
    hgetall: fail,
    multi: (): unknown => {
      const chain: Record<string, unknown> = {
        hset: (): unknown => {
          return chain;
        },
        expire: (): unknown => {
          return chain;
        },
        exec: fail,
      };
      return chain;
    },
  } as unknown as ClientType;
}

beforeEach(() => {
  SessionReplayFormFields.forgetInProcess();
});

describe("a later chunk's input events are read under their field's names (#11563)", () => {
  test("alone, as before: a walk of its own reads an input event of a field it never saw by itself", async () => {
    const snapshot: Array<JSONValue> = snapshotChunk(FORM);
    const later: Array<JSONValue> = inputChunk(TYPED);

    await scrub(snapshot);
    await scrub(later);

    expect(textsOf(later)).toEqual([
      NATIONAL_PHONE,
      "correct horse",
      NATIONAL_PHONE,
    ]);
  });

  test("with the session's fields, a phone field's national number and a password field's text are hidden; a search box's are not", async () => {
    const names: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();
    const snapshot: Array<JSONValue> = snapshotChunk(FORM);
    const later: Array<JSONValue> = inputChunk(TYPED);

    await scrub(snapshot, names);
    await scrub(later, names);

    expect(textsOf(later)).toEqual([REDACTED, REDACTED, NATIONAL_PHONE]);
  });

  test("through the store, across workers: one saves what its chunk serialized, another reads it", async () => {
    const valkey: ReturnType<typeof fakeValkey> = fakeValkey();
    const first: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: valkey.client,
      });

    await scrub(snapshotChunk(FORM), first);
    await SessionReplayFormFields.save({
      projectId: PROJECT_ID,
      sessionId: SESSION_ID,
      names: first,
      client: valkey.client,
    });

    // Another worker: nothing of the session in its own process.
    SessionReplayFormFields.forgetInProcess();

    const second: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: valkey.client,
      });
    const later: Array<JSONValue> = inputChunk(TYPED);

    await scrub(later, second);

    expect(textsOf(later)).toEqual([REDACTED, REDACTED, NATIONAL_PHONE]);

    const key: string = `${SESSION_FORM_FIELDS_KEY_PREFIX}${PROJECT_ID.toString()}:${SESSION_ID}`;

    // Only the names that change what a rule reads, never what was typed, for as long as the session's sidecars.
    expect(valkey.hashes.get(key)).toEqual({
      "10": JSON.stringify(["phone"]),
      "11": JSON.stringify(["password"]),
    });
    expect(valkey.expiries.get(key)).toBe(SESSION_FORM_FIELDS_TTL_SECONDS);
    expect(JSON.stringify([...valkey.hashes.values()])).not.toContain(
      "correct horse",
    );
  });

  test("when Valkey cannot be reached, this process remembers the session's fields, and nothing throws", async () => {
    const first: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: brokenValkey(),
      });

    await scrub(snapshotChunk(FORM), first);
    await SessionReplayFormFields.save({
      projectId: PROJECT_ID,
      sessionId: SESSION_ID,
      names: first,
      client: brokenValkey(),
    });

    const second: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: null,
      });
    const later: Array<JSONValue> = inputChunk(TYPED);

    await scrub(later, second);

    expect(textsOf(later)).toEqual([REDACTED, REDACTED, NATIONAL_PHONE]);
  });

  test("a field another chunk serializes again takes its new names", async () => {
    const names: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();

    await scrub(
      snapshotChunk([{ id: 10, attributes: { name: "phone", value: "" } }]),
      names,
    );
    // A checkout: the same node, its name changed.
    await scrub(
      snapshotChunk([{ id: 10, attributes: { name: "note", value: "" } }]),
      names,
    );

    const later: Array<JSONValue> = inputChunk([[10, NATIONAL_PHONE]]);

    await scrub(later, names);

    expect(textsOf(later)).toEqual([NATIONAL_PHONE]);
  });

  test("two sessions keep their own fields", async () => {
    const valkey: ReturnType<typeof fakeValkey> = fakeValkey();
    const ofA: SessionReplayFormFieldNames = await SessionReplayFormFields.load(
      {
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: valkey.client,
      },
    );

    await scrub(snapshotChunk(FORM), ofA);
    await SessionReplayFormFields.save({
      projectId: PROJECT_ID,
      sessionId: SESSION_ID,
      names: ofA,
      client: valkey.client,
    });

    const ofB: SessionReplayFormFieldNames = await SessionReplayFormFields.load(
      {
        projectId: PROJECT_ID,
        sessionId: "b0b0".repeat(8),
        client: valkey.client,
      },
    );
    const later: Array<JSONValue> = inputChunk(TYPED);

    await scrub(later, ofB);

    expect(textsOf(later)).toEqual([
      NATIONAL_PHONE,
      "correct horse",
      NATIONAL_PHONE,
    ]);
  });
});

describe("what a session remembers of its fields, and how much (#11563)", () => {
  test("a name is kept only when it changes what a rule reads under it", () => {
    for (const name of [
      "phone",
      "tel",
      "password",
      "api_token",
      "postal-code",
      "ssn",
    ]) {
      expect([name, namesWhatARuleReads(name)]).toEqual([name, true]);
    }

    for (const name of ["q", "search", "comment", "", "colour"]) {
      expect([name, namesWhatARuleReads(name)]).toEqual([name, false]);
    }
  });

  test("a field with no such name is read by its names in the walk, and none is kept for the session", () => {
    const names: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();

    names.remember(12, ["q", "search"]);
    names.remember(10, ["phone", "q", "tel"]);

    expect(names.get(12)).toEqual(["q", "search"]);
    // Read under all three in the walk; kept for the session under the two that name it.
    expect(names.get(10)).toEqual(["phone", "q", "tel"]);
    expect([...names.takeAdded()]).toEqual([[10, ["phone", "tel"]]]);
    // Taken once.
    expect(names.takeAdded().size).toBe(0);
  });

  test("a session remembers at most MAX_REMEMBERED_FORM_FIELDS fields, and a field seen again always", () => {
    const names: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();

    for (let id: number = 0; id < MAX_REMEMBERED_FORM_FIELDS + 5; id++) {
      names.remember(id, ["phone"]);
    }

    expect(names.size).toBe(MAX_REMEMBERED_FORM_FIELDS);
    expect(names.get(MAX_REMEMBERED_FORM_FIELDS + 1)).toBeUndefined();

    names.remember(0, ["password"]);

    expect(names.get(0)).toEqual(["password"]);
  });

  test("this process keeps at most MAX_REMEMBERED_SESSIONS sessions and MAX_FIELDS_IN_PROCESS fields, the least lately read let go", async () => {
    for (
      let session: number = 0;
      session < MAX_REMEMBERED_SESSIONS + 10;
      session++
    ) {
      const names: SessionReplayFormFieldNames =
        new SessionReplayFormFieldNames();

      names.remember(1, ["phone"]);
      await SessionReplayFormFields.save({
        projectId: PROJECT_ID,
        sessionId: `s${session}`,
        names,
        client: null,
      });
    }

    expect(SessionReplayFormFields.inProcessSize().sessions).toBe(
      MAX_REMEMBERED_SESSIONS,
    );

    // The first sessions were let go; the last is kept.
    expect(
      (
        await SessionReplayFormFields.load({
          projectId: PROJECT_ID,
          sessionId: "s0",
          client: null,
        })
      ).get(1),
    ).toBeUndefined();
    expect(
      (
        await SessionReplayFormFields.load({
          projectId: PROJECT_ID,
          sessionId: `s${MAX_REMEMBERED_SESSIONS + 9}`,
          client: null,
        })
      ).get(1),
    ).toEqual(["phone"]);

    SessionReplayFormFields.forgetInProcess();

    for (let session: number = 0; session < 12; session++) {
      const copy: SessionReplayFormFieldNames =
        new SessionReplayFormFieldNames();

      for (let id: number = 0; id < MAX_REMEMBERED_FORM_FIELDS; id++) {
        copy.remember(id, ["phone"]);
      }

      await SessionReplayFormFields.save({
        projectId: PROJECT_ID,
        sessionId: `big${session}`,
        names: copy,
        client: null,
      });
    }

    expect(SessionReplayFormFields.inProcessSize().fields).toBeLessThanOrEqual(
      MAX_FIELDS_IN_PROCESS,
    );
  });

  test("what Valkey holds that is no field's names is passed over: no list, no number, a name too long", async () => {
    const valkey: ReturnType<typeof fakeValkey> = fakeValkey();
    const key: string = `${SESSION_FORM_FIELDS_KEY_PREFIX}${PROJECT_ID.toString()}:${SESSION_ID}`;

    valkey.hashes.set(key, {
      "10": JSON.stringify(["phone"]),
      "11": "not json",
      "12": JSON.stringify({ name: "phone" }),
      "13": JSON.stringify(["x".repeat(300)]),
      "-1": JSON.stringify(["phone"]),
      "1.5": JSON.stringify(["phone"]),
      "014": JSON.stringify(["phone"]),
      "15": JSON.stringify([7, "password"]),
    });

    const names: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        client: valkey.client,
      });

    expect(names.size).toBe(2);
    expect(names.get(10)).toEqual(["phone"]);
    expect(names.get(15)).toEqual(["password"]);
  });
});

/*
 * The ingest worker reads a session's fields with the job's other reads,
 * in one pipeline (#12294), and hands load the HGETALL's reply. It is read
 * by the rules the HGETALL load makes itself is read by.
 */
describe("a session's fields read ahead by the caller (#12294)", () => {
  const KEY: string = `${SESSION_FORM_FIELDS_KEY_PREFIX}${PROJECT_ID.toString()}:${SESSION_ID}`;

  test("keyFor names the key the fields are held under", () => {
    expect(SessionReplayFormFields.keyFor(PROJECT_ID, SESSION_ID)).toBe(KEY);
    expect(
      SessionReplayFormFields.keyFor(PROJECT_ID.toString(), SESSION_ID),
    ).toBe(KEY);
  });

  test("the reply is read as the HGETALL's is, and no HGETALL is sent", async () => {
    jest.mocked(logger.warn).mockClear();

    const names: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        // Any call to it would fail, and be logged.
        client: brokenValkey(),
        held: [
          null,
          {
            "10": JSON.stringify(["phone"]),
            "11": "not json",
            "014": JSON.stringify(["phone"]),
            "15": JSON.stringify([7, "password"]),
          },
        ],
      });

    expect(names.size).toBe(2);
    expect(names.get(10)).toEqual(["phone"]);
    expect(names.get(15)).toEqual(["password"]);
    expect(jest.mocked(logger.warn)).not.toHaveBeenCalled();
  });

  test("a session Valkey holds nothing of reads as none", async () => {
    const names: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        held: [null, {}],
      });

    expect(names.size).toBe(0);
  });

  test("a read that failed is logged, and what this process holds of the session stands, as when the HGETALL threw", async () => {
    const remembered: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();

    remembered.remember(10, ["phone"]);

    await SessionReplayFormFields.save({
      projectId: PROJECT_ID,
      sessionId: SESSION_ID,
      names: remembered,
      client: null,
    });

    jest.mocked(logger.warn).mockClear();

    const names: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        held: [new Error("LOADING Valkey is loading"), null],
      });

    expect(names.get(10)).toEqual(["phone"]);
    expect(jest.mocked(logger.warn)).toHaveBeenCalledWith(
      `SessionReplayFormFields: could not read the form fields of session ${SESSION_ID}`,
    );
  });

  test("what the reply holds and what this process holds are put together, as the HGETALL's are", async () => {
    const remembered: SessionReplayFormFieldNames =
      new SessionReplayFormFieldNames();

    remembered.remember(10, ["phone"]);

    await SessionReplayFormFields.save({
      projectId: PROJECT_ID,
      sessionId: SESSION_ID,
      names: remembered,
      client: null,
    });

    const names: SessionReplayFormFieldNames =
      await SessionReplayFormFields.load({
        projectId: PROJECT_ID,
        sessionId: SESSION_ID,
        held: [null, { "11": JSON.stringify(["password"]) }],
      });

    expect(names.size).toBe(2);
    expect(names.get(10)).toEqual(["phone"]);
    expect(names.get(11)).toEqual(["password"]);
  });
});

/*
 * A session of chunks back to back, 400,000 characters of form fields and
 * input events, through the store: in time in line with its length
 * (Tests/Helpers/FastestRun).
 */
describe("in time in line with its length (#11563)", () => {
  test("a session's fields read and remembered across its chunks", async () => {
    const fields: Array<Field> = [];

    for (let id: number = 100; id < 2_100; id++) {
      fields.push({
        id,
        attributes: { name: "phone", id: `f${id}`, value: "" },
      });
    }

    const typed: Array<[number, string]> = fields.map(
      (field: Field): [number, string] => {
        return [field.id, NATIONAL_PHONE];
      },
    );

    const timed: FastestRun<number> = await fastestRunAsync({
      run: async (): Promise<number> => {
        SessionReplayFormFields.forgetInProcess();

        const valkey: ReturnType<typeof fakeValkey> = fakeValkey();
        let hidden: number = 0;

        for (const chunk of [
          snapshotChunk(fields),
          inputChunk(typed),
          inputChunk(typed),
          inputChunk(typed),
        ]) {
          const names: SessionReplayFormFieldNames =
            await SessionReplayFormFields.load({
              projectId: PROJECT_ID,
              sessionId: SESSION_ID,
              client: valkey.client,
            });

          await scrub(chunk, names);
          await SessionReplayFormFields.save({
            projectId: PROJECT_ID,
            sessionId: SESSION_ID,
            names,
            client: valkey.client,
          });

          hidden += textsOf(chunk).filter((text: JSONValue | undefined) => {
            return text === REDACTED;
          }).length;
        }

        return hidden;
      },
      limitInMs: 2000,
    });

    expect(timed.inMs).toBeLessThan(2000);
    expect(timed.result).toBe(3 * 2_000);
  });
});
