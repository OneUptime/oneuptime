#!/usr/bin/env node
"use strict";

/*
 * Exports golden JSON wire fixtures directly from OneUptime's Node
 * `JSONFunctions.serialize` / `JSONFunctions.deserialize` / `nestJson`
 * across all 56 `ObjectType` variants and prototype-pollution edge cases.
 *
 * Output: rust/crates/ou-wire/fixtures/golden_wire.json
 */

const fs = require("fs");
const path = require("path");
const tsNode = require("ts-node");

const REPO_ROOT = path.resolve(__dirname, "../..");

tsNode.register({
  transpileOnly: true,
  project: path.join(REPO_ROOT, "packages/Common/tsconfig.json"),
});

// Ensure lazy SerializableObjectDictionary registrations (MonitorSteps etc.) are loaded.
require(
  path.join(REPO_ROOT, "packages/Common/Types/JoinedSerializableObjects.ts"),
);

const { ObjectType } = require(
  path.join(REPO_ROOT, "packages/Common/Types/JSON.ts"),
);
const JSONFunctions = require(
  path.join(REPO_ROOT, "packages/Common/Types/JSONFunctions.ts"),
).default;
const ObjectID = require(
  path.join(REPO_ROOT, "packages/Common/Types/ObjectID.ts"),
).default;
const Name = require(
  path.join(REPO_ROOT, "packages/Common/Types/Name.ts"),
).default;
const Email = require(
  path.join(REPO_ROOT, "packages/Common/Types/Email.ts"),
).default;
const Phone = require(
  path.join(REPO_ROOT, "packages/Common/Types/Phone.ts"),
).default;
const Color = require(
  path.join(REPO_ROOT, "packages/Common/Types/Color.ts"),
).default;
const Domain = require(
  path.join(REPO_ROOT, "packages/Common/Types/Domain.ts"),
).default;
const Version = require(
  path.join(REPO_ROOT, "packages/Common/Types/Version.ts"),
).default;
const IP = require(
  path.join(REPO_ROOT, "packages/Common/Types/IP/IP.ts"),
).default;
const Route = require(
  path.join(REPO_ROOT, "packages/Common/Types/API/Route.ts"),
).default;
const URLType = require(
  path.join(REPO_ROOT, "packages/Common/Types/API/URL.ts"),
).default;
const Hostname = require(
  path.join(REPO_ROOT, "packages/Common/Types/API/Hostname.ts"),
).default;
const Port = require(
  path.join(REPO_ROOT, "packages/Common/Types/Port.ts"),
).default;
const HashedString = require(
  path.join(REPO_ROOT, "packages/Common/Types/HashedString.ts"),
).default;
const Decimal = require(
  path.join(REPO_ROOT, "packages/Common/Types/Decimal.ts"),
).default;
const PositiveNumber = require(
  path.join(REPO_ROOT, "packages/Common/Types/PositiveNumber.ts"),
).default;
const Recurring = require(
  path.join(REPO_ROOT, "packages/Common/Types/Events/Recurring.ts"),
).default;
const EventInterval = require(
  path.join(REPO_ROOT, "packages/Common/Types/Events/EventInterval.ts"),
).default;
const RestrictionTimes = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/OnCallDutyPolicy/RestrictionTimes.ts",
  ),
).default;
const MonitorSteps = require(
  path.join(REPO_ROOT, "packages/Common/Types/Monitor/MonitorSteps.ts"),
).default;
const MonitorStep = require(
  path.join(REPO_ROOT, "packages/Common/Types/Monitor/MonitorStep.ts"),
).default;
const MonitorCriteria = require(
  path.join(REPO_ROOT, "packages/Common/Types/Monitor/MonitorCriteria.ts"),
).default;
const MonitorCriteriaInstance = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/Monitor/MonitorCriteriaInstance.ts",
  ),
).default;

const EqualTo = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/EqualTo.ts"),
).default;
const EqualToOrNull = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/EqualToOrNull.ts"),
).default;
const NotEqual = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotEqual.ts"),
).default;
const NotEqualOrNull = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotEqualOrNull.ts"),
).default;
const GreaterThan = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/GreaterThan.ts"),
).default;
const GreaterThanOrEqual = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/BaseDatabase/GreaterThanOrEqual.ts",
  ),
).default;
const GreaterThanOrNull = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/BaseDatabase/GreaterThanOrNull.ts",
  ),
).default;
const LessThan = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/LessThan.ts"),
).default;
const LessThanOrEqual = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/LessThanOrEqual.ts"),
).default;
const LessThanOrNull = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/LessThanOrNull.ts"),
).default;
const InBetween = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/InBetween.ts"),
).default;
const NotNull = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotNull.ts"),
).default;
const IsNull = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/IsNull.ts"),
).default;
const Search = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/Search.ts"),
).default;
const MultiSearch = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/MultiSearch.ts"),
).default;
const Includes = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/Includes.ts"),
).default;
const IncludesAll = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/IncludesAll.ts"),
).default;
const IncludesAnyOfGroups = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/BaseDatabase/IncludesAnyOfGroups.ts",
  ),
).default;
const IncludesNone = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/IncludesNone.ts"),
).default;
const IncludesNoneOrNull = require(
  path.join(
    REPO_ROOT,
    "packages/Common/Types/BaseDatabase/IncludesNoneOrNull.ts",
  ),
).default;
const StartsWith = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/StartsWith.ts"),
).default;
const EndsWith = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/EndsWith.ts"),
).default;
const NotContains = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotContains.ts"),
).default;
const Wildcard = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/Wildcard.ts"),
).default;
const NotWildcard = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotWildcard.ts"),
).default;
const OnWatchlist = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/OnWatchlist.ts"),
).default;
const NotOnWatchlist = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/NotOnWatchlist.ts"),
).default;
const OwnedBy = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/OwnedBy.ts"),
).default;
const LinkedTo = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/LinkedTo.ts"),
).default;
const FilterGroups = require(
  path.join(REPO_ROOT, "packages/Common/Types/BaseDatabase/FilterGroups.ts"),
).default;

const UUID_1 = "11111111-1111-4111-8111-111111111111";
const UUID_2 = "22222222-2222-4222-8222-222222222222";
const FIXED_DATE = new Date("2026-01-15T12:30:45.123Z");

const criteriaInstance = new MonitorCriteriaInstance();
criteriaInstance.data = {
  id: "crit-1",
  monitorStatusId: new ObjectID(UUID_1),
  filterCondition: "All",
  filters: [],
  incidents: [],
  alerts: [],
  createAlerts: false,
  changeMonitorStatus: true,
  createIncidents: false,
  isEnabled: true,
  name: "Healthy",
  description: "All checks pass",
};

const criteria = new MonitorCriteria();
criteria.data = {
  monitorCriteriaInstanceArray: [criteriaInstance],
};

const step = new MonitorStep();
step.data = {
  id: "step-1",
  monitorDestination: URLType.fromString("https://status.oneuptime.com/health"),
  monitorDestinationPort: new Port(443),
  monitorCriteria: criteria,
  requestType: "GET",
};

const steps = new MonitorSteps();
steps.data = {
  monitorStepsInstanceArray: [step],
  defaultMonitorStatusId: new ObjectID(UUID_2),
};

const recurring = new Recurring();
recurring.intervalType = EventInterval.Day;
recurring.intervalCount = new PositiveNumber(2);

const sampleObjects = {
  ObjectID: new ObjectID(UUID_1),
  Decimal: new Decimal(42.5),
  Name: new Name("Ada Lovelace"),
  Email: new Email("ada@oneuptime.com"),
  Phone: new Phone("+14155552671"),
  Color: new Color("#000000"),
  Domain: new Domain("oneuptime.com"),
  Version: new Version("18.7.0"),
  IP: new IP("203.0.113.42"),
  Route: new Route("/api/incident"),
  URL: URLType.fromString("https://oneuptime.com/dashboard?tab=1"),
  Permission: "ProjectOwner",
  Port: new Port(8443),
  Hostname: new Hostname("api.oneuptime.com"),
  HashedString: new HashedString("deadbeef"),
  DateTime: FIXED_DATE,
  Buffer: Buffer.from([0, 1, 2, 255, 65, 66]),
  PositiveNumber: new PositiveNumber(7).toJSON(),
  Recurring: recurring,
  RestrictionTimes: RestrictionTimes.getDefault(),
  MonitorSteps: steps,
  MonitorStep: step,
  MonitorCriteria: criteria,
  MonitorCriteriaInstance: criteriaInstance,
  DashboardComponent: {
    _type: ObjectType.DashboardComponent,
    componentId: new ObjectID(UUID_1),
    componentType: "Chart",
    topInDashboardUnits: 0,
    leftInDashboardUnits: 0,
    widthInDashboardUnits: 6,
    heightInDashboardUnits: 4,
    minWidthInDashboardUnits: 2,
    minHeightInDashboardUnits: 2,
  },
  DashboardViewConfig: {
    _type: ObjectType.DashboardViewConfig,
    components: [],
    heightInDashboardUnits: 12,
  },
  EqualTo: new EqualTo("active"),
  EqualToOrNull: new EqualToOrNull(10),
  NotEqual: new NotEqual("closed"),
  NotEqualOrNull: new NotEqualOrNull(0),
  GreaterThan: new GreaterThan(100),
  GreaterThanOrEqual: new GreaterThanOrEqual(200),
  GreaterThanOrNull: new GreaterThanOrNull(5),
  LessThan: new LessThan(50),
  LessThanOrEqual: new LessThanOrEqual(75),
  LessThanOrNull: new LessThanOrNull(10),
  InBetween: new InBetween(1, 10, true),
  InBetweenExclusiveEnd: new InBetween(1, 10, { includesEnd: false }),
  NotNull: new NotNull(),
  IsNull: new IsNull(),
  Search: new Search("latency"),
  MultiSearch: new MultiSearch({
    value: "timeout",
    fields: ["title", "description"],
  }),
  Includes: new Includes([new ObjectID(UUID_1), "label-a"]),
  IncludesAll: new IncludesAll(["tag-1", "tag-2"]),
  IncludesAnyOfGroups: new IncludesAnyOfGroups([["g1-a", "g1-b"], ["g2-a"]]),
  IncludesNone: new IncludesNone(["ignored"]),
  IncludesNoneOrNull: new IncludesNoneOrNull(["muted"]),
  StartsWith: new StartsWith("prod-"),
  EndsWith: new EndsWith(".internal"),
  NotContains: new NotContains("debug"),
  Wildcard: new Wildcard(["svc-*", "api-?"]),
  NotWildcard: new NotWildcard(["test-*"]),
  OnWatchlist: new OnWatchlist(UUID_1),
  NotOnWatchlist: new NotOnWatchlist(UUID_2),
  OwnedBy: new OwnedBy({
    match: "AnyOf",
    userIds: [UUID_1],
    teamIds: [UUID_2],
    me: true,
    myTeams: false,
  }),
  LinkedTo: new LinkedTo({
    match: "NoneOf",
    relations: { monitors: [UUID_1] },
  }),
  FilterGroups: new FilterGroups({
    match: "AnyOf",
    groups: [
      { severity: new EqualTo("critical"), archived: new IsNull() },
      { name: new NotEqual("test") },
    ],
  }),
};

const serializedVariants = {};
for (const [key, value] of Object.entries(sampleObjects)) {
  const wire = JSON.parse(
    JSON.stringify(JSONFunctions.serialize({ v: value })),
  );
  const roundTripped = JSON.parse(
    JSON.stringify(JSONFunctions.serialize(JSONFunctions.deserialize(wire))),
  );
  serializedVariants[key] = {
    wire: wire.v,
    roundTripped: roundTripped.v,
  };
}

// Prototype pollution fixtures
const rootProtoInput = JSON.parse(
  '{"__proto__":"drop-at-root","safe":1,"nested":{"__proto__":"keep-primitive","ok":true},"nestedObj":{"__proto__":{"polluted":true},"ok":true}}',
);
const deserializedProto = JSON.parse(
  JSON.stringify(
    JSONFunctions.serialize(JSONFunctions.deserialize(rootProtoInput)),
  ),
);

const nestInput = JSON.parse(
  '{"a.b":1,"a.__proto__":"keep","a.__proto__.x":"drop","constructor.prototype.pwn":"drop","__proto__.polluted":"drop"}',
);
const nestedOutput = JSON.parse(
  JSON.stringify(JSONFunctions.nestJson(nestInput)),
);

const payload = {
  objectTypeCount: Object.keys(ObjectType).length,
  objectTypes: Object.values(ObjectType),
  variants: serializedVariants,
  protoDeserialize: {
    input: rootProtoInput,
    output: deserializedProto,
  },
  nestJson: {
    input: nestInput,
    output: nestedOutput,
  },
};

const outPath = path.join(
  REPO_ROOT,
  "rust/crates/ou-wire/fixtures/golden_wire.json",
);
fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
process.stdout.write(
  `Wrote ${outPath} (${payload.objectTypeCount} ObjectTypes, ${Object.keys(serializedVariants).length} fixtures)\n`,
);
