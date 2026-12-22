# @oneuptime/sdk

A typed TypeScript client for OneUptime's API and its live updates, with a
TypeScript interface and a descriptor for every OneUptime model. It has no
runtime dependencies: no TypeORM, no reflect-metadata, no Socket.IO of its
own.

## Install

```sh
npm install @oneuptime/sdk
```

Node.js 22 or later, or any browser with `fetch`.

## The models

`src/generated` holds, for each OneUptime model some permission may use
through the API (Postgres and ClickHouse alike):

- an interface of its record, each field optional (a record holds the fields
  it was read or written with) and `| null` where the column can hold null:
  `Incident`, `Monitor`, `Log`, ...
- the names of its columns and relations: `IncidentColumn`,
  `IncidentRelation`;
- a descriptor: its table, its API path, each column's type, TypeScript type,
  nullability and flags (encrypted, hashed, computed, unique, ...), who may
  create, read and change it as the server enforces it, and its relations:
  `IncidentDescriptor`.

`DATABASE_MODEL_DESCRIPTORS` and `ANALYTICS_MODEL_DESCRIPTORS` list them all.

Left out are the models no permission may create, read, update or delete:
their table access lists are all empty, so the API lets only OneUptime
itself and a server admin reach them. They are the license server's records
(`EnterpriseLicense`, its instances, activity and access links), the
server's own settings, keys and health records (`GlobalConfig`,
`InstanceSamlSigningKey`, `InstanceHealthLog`, ...), sessions and tokens
(`EmailVerificationToken`, `StatusPagePrivateUserSession`, `McpOAuthToken`,
...), and ClickHouse's internal tables (the metric aggregates and
baselines, the Security Events vaults). The opening comment of
`src/generated/Index.ts` names every one. A relation to one of them is typed
`JSONObject`: the API answers with what the relation may read of the record.

Left out of a model are the columns no permission may set, read or change -
reset and sign-in tokens, key hashes, challenges only OneUptime reads - and
the relations stored in them. A column a create answers once (`shownOnce`),
or one a relation read may return (`readOnRelation`), stays.

A column's descriptor gives the lists the server enforces: the ones its model
declares, merged as Common's models merge them. The id follows the table's
lists, and so do the timestamps, but that Project API Key reads them where
the table names the SSO marker; the version is read as the timestamps are.
The columns that say what created and last changed a record are read by
whoever may read who created it (the record's readers, where the model does
not say), never by a status page's visitor, and no request writes them. A
rule's criteria and an on-call rule's paging and working-hours columns follow
the table's lists. A column's `readOnRelation` says who may read it through a
relation to its model: `"every-reader-of-the-relation"`, whatever its own
lists say, or `"column-readers"`, only those its own read list names - a
select through the relation that names such a column is refused whole for
anyone else.

A descriptor is typed by its interface: one whose column has another type than
its field, says it can hold null when the field cannot (or the other way
round), or names a column the model does not have, does not compile.

## The API

```ts
import {
  Filter,
  Incident,
  IncidentDescriptor,
  ListResult,
  OneUptimeClient,
} from "@oneuptime/sdk";

const client: OneUptimeClient = new OneUptimeClient({
  url: "https://oneuptime.com", // or your own installation's address
  apiKey: process.env["ONEUPTIME_API_KEY"], // Project Settings, API Keys
  projectId: "6ee0a2a2-0b1f-4a8e-9b51-36c4a2d1e0a1",
});

const incidents = client.model(IncidentDescriptor);

const list: ListResult<Incident> = await incidents.getList({
  query: {
    title: Filter.search("database"),
    declaredAt: Filter.greaterThan(new Date("2026-01-01")),
    labels: Filter.includes([labelId]),
  },
  select: { title: true, declaredAt: true, currentIncidentState: { name: true } },
  sort: { declaredAt: "DESC" },
  limit: 50,
});

const incident: Incident | null = await incidents.getItem(id, {
  select: { title: true },
});
const created: Incident = await incidents.create({ title: "Database down", ... });
await incidents.update(id, { title: "Database back" });
await incidents.delete(id);
const open: number = await incidents.count({ query: { currentIncidentStateId: stateId } });
```

`client.analyticsModel(LogDescriptor)` does the same for a ClickHouse model.

Each call is one of the routes every model has under `/api<its path>`
(`get-list`, `count`, `<id>/get-item`, ...), sent with the project in the
`tenantid` header and the key in `APIKey`. `isMultiTenantRequest: true` asks
in every project the key may read instead, for a model that allows it. A
refused request throws `OneUptimeApiError`, with the status and the API's
message; `getItem` answers `null` for a record that is not there or not
readable.

Values go over the wire in OneUptime's own JSON form (`{"_type": "ObjectID",
"value": "..."}`, `{"_type": "DateTime", ...}`): the client writes and reads
it, so a record holds plain strings, numbers, `Date`s and `Uint8Array`s.
JSON columns are handed back as the API sent them, to be sent back as they
are. Pass `models: DATABASE_MODEL_DESCRIPTORS` to have related records
(`currentIncidentState` above) read field by field too.

`fetch` defaults to the global one; pass your own in the options (a proxy's,
a test's).

### Filters

`Filter.equalTo`, `notEqual`, `greaterThan`, `lessThan`, `inBetween`,
`isNull`, `notNull`, `search`, `startsWith`, `endsWith`, `notContains`,
`multiSearch`, `wildcard`, `includes`, `includesAll`, `includesNone`,
`includesAnyOfGroups` and the rest of OneUptime's query operators, each typed
by the field it filters (text filters only for text). A query of a Postgres
model also takes `owners: Filter.ownedBy({ me: true })`,
`linkedTo: Filter.linkedTo({ monitors: [monitorId] })` and
`filterGroups: Filter.filterGroups([...])`.

## Live updates

```ts
import { io } from "socket.io-client";
import { IncidentDescriptor, RealtimeClient } from "@oneuptime/sdk";

const realtime: RealtimeClient = new RealtimeClient({
  url: "https://oneuptime.com",
  socketFactory: (url, options) => {
    return io(url, options);
  },
  accessToken: sessionAccessToken, // Node: a signed-in person's session; a browser sends its cookie
});

const stop: () => void = realtime.listenToModelEvent(
  { model: IncidentDescriptor, eventType: "Create", projectId },
  (event) => {
    console.log("created", event.modelId);
  },
  (result) => {
    // "Joined", or why not: "NotAuthorized", "SsoRequired", "NoAnswer", ...
  },
);
```

A `modelId` listens to one record's every change. `listenToProjectUsage`
hears that the products a project uses changed, and `onSessionEvent` what
the server says of the session (`AuthenticationRequired`, `SessionExpiring`,
`SsoAuthorizationRequired`, `ProjectRoomsLeft`). The client joins every room
again when the socket reconnects. Live updates take a person's session, not
an API key.

## Developing

The models are generated from OneUptime's schema (`rust/schema-ir`); never
edit `src/generated` by hand. After a model changes:

```sh
cd rust && cargo run -p oneuptime -- generate ts-sdk
```

CI fails while the committed models differ from what that writes
(`oneuptime generate all --check`). `src/runtime` is written by hand.

```sh
npm test         # jest, at 100% coverage of src/runtime
npm run compile  # tsc over every model, the runtime and the tests
npm run build    # build/dist, what npm publishes
```
