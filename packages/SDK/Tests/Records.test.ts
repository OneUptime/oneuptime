import { describe, expect, test } from "@jest/globals";
import { LogDescriptor } from "../src/generated/AnalyticsModels/Log";
import { FileDescriptor } from "../src/generated/DatabaseModels/File";
import { IncidentDescriptor } from "../src/generated/DatabaseModels/Incident";
import { IncidentStateDescriptor } from "../src/generated/DatabaseModels/IncidentState";
import { LabelDescriptor } from "../src/generated/DatabaseModels/Label";
import { UserDescriptor } from "../src/generated/DatabaseModels/User";
import { encodeDateTime, encodeObjectId } from "../src/runtime/Codec";
import type { AnyModelDescriptor } from "../src/runtime/Descriptor";
import { Filter } from "../src/runtime/Query";
import {
  createModelRegistry,
  decodeRecord,
  encodeQuery,
  encodeRecord,
  encodeValue,
  ModelRegistry,
} from "../src/runtime/Records";

const PROJECT_ID: string = "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1";
const STATE_ID: string = "1c9f3a3e-7f43-4a5d-a9b7-7d35a1f0b2c4";
const LABEL_ID: string = "2d8e4b4f-8a54-4b6e-b0c8-8e46b2a1c3d5";
const DECLARED_AT: Date = new Date("2026-05-04T03:02:01.000Z");

const NO_MODELS: ModelRegistry = createModelRegistry([]);

const REGISTRY: ModelRegistry = createModelRegistry([
  IncidentDescriptor,
  IncidentStateDescriptor,
  LabelDescriptor,
]);

describe("createModelRegistry", () => {
  test("finds each model by its table", () => {
    expect(REGISTRY.get("IncidentState")).toBe(IncidentStateDescriptor);
    expect(REGISTRY.get("Label")).toBe(LabelDescriptor);
    expect(REGISTRY.get("Monitor")).toBeUndefined();
    expect(REGISTRY.size).toBe(3);
  });
});

describe("encodeValue: a column's value as the server reads it", () => {
  test("a Postgres model's ids, dates, bytes and secrets in the wire's form, as Common's models hold them", () => {
    const columns: typeof IncidentDescriptor.columns =
      IncidentDescriptor.columns;

    expect(
      encodeValue(IncidentDescriptor, columns.projectId, PROJECT_ID, "write"),
    ).toEqual(encodeObjectId(PROJECT_ID));
    expect(
      encodeValue(IncidentDescriptor, columns.declaredAt, DECLARED_AT, "query"),
    ).toEqual(encodeDateTime(DECLARED_AT));
    expect(
      encodeValue(
        FileDescriptor,
        FileDescriptor.columns.file,
        Uint8Array.from([1, 2]),
        "write",
      ),
    ).toEqual({ _type: "Buffer", value: { type: "Buffer", data: [1, 2] } });
    expect(
      encodeValue(
        UserDescriptor,
        UserDescriptor.columns.password,
        "correct horse",
        "write",
      ),
    ).toEqual({ _type: "HashedString", value: "correct horse" });
  });

  test("a record's own id, text and other values as they are", () => {
    const columns: typeof IncidentDescriptor.columns =
      IncidentDescriptor.columns;

    expect(
      encodeValue(IncidentDescriptor, columns._id, STATE_ID, "write"),
    ).toBe(STATE_ID);
    expect(
      encodeValue(IncidentDescriptor, columns.title, "DB down", "write"),
    ).toBe("DB down");
    expect(
      encodeValue(IncidentDescriptor, columns.incidentNumber, 4, "write"),
    ).toBe(4);
    expect(
      encodeValue(IncidentDescriptor, columns.projectId, null, "write"),
    ).toBeNull();
  });

  test("a ClickHouse model's data takes a date as its text and an id as it is; its query, the wire's form", () => {
    const columns: typeof LogDescriptor.columns = LogDescriptor.columns;

    expect(encodeValue(LogDescriptor, columns.time, DECLARED_AT, "write")).toBe(
      "2026-05-04T03:02:01.000Z",
    );
    expect(
      encodeValue(LogDescriptor, columns.projectId, PROJECT_ID, "write"),
    ).toBe(PROJECT_ID);
    expect(
      encodeValue(LogDescriptor, columns.time, DECLARED_AT, "query"),
    ).toEqual(encodeDateTime(DECLARED_AT));
    expect(
      encodeValue(LogDescriptor, columns.projectId, PROJECT_ID, "query"),
    ).toEqual(encodeObjectId(PROJECT_ID));
  });
});

describe("encodeRecord: a create's or an update's data", () => {
  test("writes each column for its type, and each related record by its model", () => {
    expect(
      encodeRecord(
        IncidentDescriptor,
        {
          title: "Database down",
          declaredAt: DECLARED_AT,
          projectId: PROJECT_ID,
          description: undefined,
          customFields: { owner: "payments", at: "2026" },
          currentIncidentState: { _id: STATE_ID, createdAt: DECLARED_AT },
          labels: [{ _id: LABEL_ID, projectId: PROJECT_ID }],
          notAColumn: 1,
        },
        REGISTRY,
      ),
    ).toEqual({
      title: "Database down",
      declaredAt: encodeDateTime(DECLARED_AT),
      projectId: encodeObjectId(PROJECT_ID),
      customFields: { owner: "payments", at: "2026" },
      currentIncidentState: {
        _id: STATE_ID,
        createdAt: encodeDateTime(DECLARED_AT),
      },
      labels: [{ _id: LABEL_ID, projectId: encodeObjectId(PROJECT_ID) }],
      notAColumn: 1,
    });
  });

  test("a related record of a model it was not given: dates and bytes in the wire's form, the rest as it is", () => {
    expect(
      encodeRecord(
        IncidentDescriptor,
        {
          currentIncidentState: {
            _id: STATE_ID,
            createdAt: DECLARED_AT,
            icon: Uint8Array.from([5]),
            name: "Open",
            skipped: undefined,
          },
          labels: [LABEL_ID, null],
          createdByUser: null,
        },
        NO_MODELS,
      ),
    ).toEqual({
      currentIncidentState: {
        _id: STATE_ID,
        createdAt: encodeDateTime(DECLARED_AT),
        icon: { _type: "Buffer", value: { type: "Buffer", data: [5] } },
        name: "Open",
      },
      labels: [LABEL_ID, null],
      createdByUser: null,
    });
  });

  test("a key named like a prototype's is a key like any other", () => {
    const encoded: Record<string, unknown> = encodeRecord(
      IncidentDescriptor,
      JSON.parse('{"__proto__": {"polluted": true}, "constructor": "x"}'),
      NO_MODELS,
    );

    expect(Object.getPrototypeOf(encoded)).toBe(Object.prototype);
    expect(Object.keys(encoded)).toEqual(["__proto__", "constructor"]);
    expect(encoded["constructor"]).toBe("x");
  });
});

describe("encodeQuery", () => {
  test("writes values and the values in filters for their columns", () => {
    expect(
      encodeQuery(IncidentDescriptor, {
        projectId: PROJECT_ID,
        declaredAt: Filter.inBetween(
          DECLARED_AT,
          new Date("2026-05-05T00:00:00.000Z"),
        ),
        currentIncidentStateId: Filter.includes([STATE_ID]),
        title: Filter.search("database"),
        incidentNumber: Filter.greaterThan(10),
        description: null,
        rootCause: Filter.isNull(),
        slug: undefined,
        labels: Filter.includesAnyOfGroups([[LABEL_ID]]),
        monitors: { selected: true },
        "not a column": "as it is",
      }),
    ).toEqual({
      projectId: encodeObjectId(PROJECT_ID),
      declaredAt: {
        _type: "InBetween",
        startValue: encodeDateTime(DECLARED_AT),
        endValue: encodeDateTime(new Date("2026-05-05T00:00:00.000Z")),
      },
      currentIncidentStateId: {
        _type: "Includes",
        value: [encodeObjectId(STATE_ID)],
      },
      title: { _type: "Search", value: "database" },
      incidentNumber: { _type: "GreaterThan", value: 10 },
      description: null,
      rootCause: { _type: "IsNull", value: null },
      labels: {
        _type: "IncludesAnyOfGroups",
        value: [[encodeObjectId(LABEL_ID)]],
      },
      monitors: { selected: true },
      "not a column": "as it is",
    });
  });

  test("keeps what is not a filter's value as it is", () => {
    expect(
      encodeQuery(IncidentDescriptor, {
        title: Filter.multiSearch("db", ["title", "description"]),
        customFields: { _type: "NotAFilter", value: PROJECT_ID },
      }),
    ).toEqual({
      title: {
        _type: "MultiSearch",
        value: "db",
        fields: ["title", "description"],
      },
      customFields: { _type: "NotAFilter", value: PROJECT_ID },
    });
  });

  test("text the server matches is sent as it is, even of an id's column", () => {
    expect(
      encodeQuery(IncidentDescriptor, {
        projectId: Filter.startsWith("6ee0"),
        currentIncidentStateId: Filter.wildcard(["1c9f*"]),
        createdByUserId: Filter.onWatchlist("vip_users"),
      }),
    ).toEqual({
      projectId: { _type: "StartsWith", value: "6ee0" },
      currentIncidentStateId: { _type: "Wildcard", value: ["1c9f*"] },
      createdByUserId: { _type: "OnWatchlist", value: "vip_users" },
    });
  });

  test("owners and links name records by their ids as text; each of the groups is a query of the record's columns", () => {
    expect(
      encodeQuery(IncidentDescriptor, {
        owners: Filter.ownedBy({ userIds: [LABEL_ID], me: true }),
        linkedTo: Filter.linkedTo({ monitors: [STATE_ID] }),
        filterGroups: Filter.filterGroups(
          [
            { currentIncidentStateId: STATE_ID, title: Filter.search("db") },
            { declaredAt: Filter.lessThan(DECLARED_AT) },
          ],
          { match: "NoneOf" },
        ),
      }),
    ).toEqual({
      owners: {
        _type: "OwnedBy",
        match: "AnyOf",
        userIds: [LABEL_ID],
        teamIds: [],
        me: true,
      },
      linkedTo: {
        _type: "LinkedTo",
        match: "AnyOf",
        relations: { monitors: [STATE_ID] },
      },
      filterGroups: {
        _type: "FilterGroups",
        match: "NoneOf",
        groups: [
          {
            currentIncidentStateId: encodeObjectId(STATE_ID),
            title: { _type: "Search", value: "db" },
          },
          {
            declaredAt: {
              _type: "LessThan",
              value: encodeDateTime(DECLARED_AT),
            },
          },
        ],
      },
    });
  });

  test("groups the server will refuse are sent as they are, for it to say why", () => {
    const query: Record<string, unknown> = {
      filterGroups: {
        _type: "FilterGroups",
        match: "AnyOf",
        groups: ["not a group", null],
      },
    };

    expect(encodeQuery(IncidentDescriptor, query)).toEqual(query);
    expect(
      encodeQuery(IncidentDescriptor, {
        filterGroups: { _type: "FilterGroups", groups: "none" },
      }),
    ).toEqual({ filterGroups: { _type: "FilterGroups", groups: "none" } });
    expect(
      encodeQuery(IncidentDescriptor, { filterGroups: [{ title: "a" }] }),
    ).toEqual({ filterGroups: [{ title: "a" }] });
  });

  test("a ClickHouse model's query in the wire's form", () => {
    expect(
      encodeQuery(LogDescriptor, {
        projectId: PROJECT_ID,
        time: Filter.greaterThanOrEqual(DECLARED_AT),
        severityText: Filter.includes(["ERROR", "FATAL"]),
        attributes: { "service.name": "api" },
      }),
    ).toEqual({
      projectId: encodeObjectId(PROJECT_ID),
      time: { _type: "GreaterThanOrEqual", value: encodeDateTime(DECLARED_AT) },
      severityText: { _type: "Includes", value: ["ERROR", "FATAL"] },
      attributes: { "service.name": "api" },
    });
  });
});

describe("decodeRecord: a record the API answered with", () => {
  test("reads each column as its interface types it, and each related record by its model", () => {
    const decoded: Record<string, unknown> = decodeRecord(
      IncidentDescriptor,
      {
        _id: "c0ffee00-0000-4000-8000-000000000001",
        title: "Database down",
        declaredAt: encodeDateTime(DECLARED_AT),
        projectId: encodeObjectId(PROJECT_ID),
        incidentNumber: 42,
        customFields: { at: encodeDateTime(DECLARED_AT) },
        currentIncidentState: {
          _id: STATE_ID,
          name: "Open",
          color: { _type: "Color", value: "#ff0000" },
          createdAt: encodeDateTime(DECLARED_AT),
          order: { _type: "PositiveNumber", value: 1 },
        },
        labels: [{ _id: LABEL_ID, projectId: encodeObjectId(PROJECT_ID) }],
        createdByUser: null,
        _miscData: { kept: true },
      },
      REGISTRY,
    );

    expect(decoded).toEqual({
      _id: "c0ffee00-0000-4000-8000-000000000001",
      title: "Database down",
      declaredAt: DECLARED_AT,
      projectId: PROJECT_ID,
      incidentNumber: 42,
      // JSON as it came, to be sent back as it is.
      customFields: { at: encodeDateTime(DECLARED_AT) },
      currentIncidentState: {
        _id: STATE_ID,
        name: "Open",
        color: "#ff0000",
        createdAt: DECLARED_AT,
        order: 1,
      },
      labels: [{ _id: LABEL_ID, projectId: PROJECT_ID }],
      createdByUser: null,
      _miscData: { kept: true },
    });
  });

  test("a related record of a model it was not given, by the wire's own types", () => {
    expect(
      decodeRecord(
        IncidentDescriptor,
        {
          currentIncidentState: {
            _id: STATE_ID,
            createdAt: encodeDateTime(DECLARED_AT),
            order: "3",
          },
          labels: ["not a record"],
        },
        NO_MODELS,
      ),
    ).toEqual({
      currentIncidentState: {
        _id: STATE_ID,
        createdAt: DECLARED_AT,
        order: "3",
      },
      labels: ["not a record"],
    });
  });

  test("a ClickHouse record: dates, 64-bit numbers as text, and maps as they came", () => {
    const descriptor: AnyModelDescriptor = LogDescriptor;

    expect(
      decodeRecord(
        descriptor,
        {
          time: "2026-05-04T03:02:01.000Z",
          timeUnixNano: "1777863721000000000",
          attributes: { "service.name": "api" },
          projectId: encodeObjectId(PROJECT_ID),
        },
        REGISTRY,
      ),
    ).toEqual({
      time: DECLARED_AT,
      timeUnixNano: 1777863721000000000,
      attributes: { "service.name": "api" },
      projectId: PROJECT_ID,
    });
  });

  test("never takes a key an object inherits for a column", () => {
    const decoded: Record<string, unknown> = decodeRecord(
      IncidentDescriptor,
      JSON.parse('{"toString": "text", "__proto__": {"polluted": true}}'),
      NO_MODELS,
    );

    expect(decoded["toString"]).toBe("text");
    expect(Object.getPrototypeOf(decoded)).toBe(Object.prototype);
    expect(Object.keys(decoded)).toEqual(["toString", "__proto__"]);
  });
});
