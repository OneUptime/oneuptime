import Entities from "../../../../Models/DatabaseModels/Index";
import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import NetworkDevice from "../../../../Models/DatabaseModels/NetworkDevice";
import PostgresAppInstance from "../../../../Server/Infrastructure/PostgresDatabase";
import InventoryItemService from "../../../../Server/Services/InventoryItemService";
import {
  describeNetworkDevice,
  ErasedInventorySource,
  INVENTORY_SOURCES,
  INVENTORY_SYNC_PAGE_SIZE,
  InventoryRowProjection,
  InventorySourcePage,
  InventorySyncResult,
  syncInventorySource,
} from "../../../../Server/Utils/Telemetry/InventoryEntityRegistry";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { DataSource } from "typeorm";

/*
 * The inventory mirror's reconcile EXECUTED on Postgres (issues #4107,
 * #4569).
 *
 * Three things only a real database shows:
 *
 *   1. A mirrored network device's Attributes card now carries its serial,
 *      MAC, make, model and firmware. The unit suites prove `describe`
 *      builds that bag; this proves the reconcile writes it into the
 *      migrated `jsonb` column and that it reads back intact.
 *
 *   2. The drift check compared `JSON.stringify` of the bag it built with
 *      the bag it read back. jsonb does not keep insertion order — it
 *      stores keys shortest-first — so any bag with keys of different
 *      lengths looked drifted on every pass and every such row was
 *      rewritten every fifteen minutes. The cloud-resource mirror had been
 *      doing it all along; the richer network-device bag would have joined
 *      it. The unit suite simulates jsonb's ordering; this uses jsonb.
 *
 *   3. Its asset details reach across tables (issue #4569): the site it is
 *      assigned to, the role an operator gave it, and the project's own
 *      names for the roles the classifier finds - joined and looked up by
 *      the real queries, against the real NetworkSite and NetworkDeviceRole
 *      tables.
 *
 *   4. A table's orphans are swept only when it has lost a row (#12160),
 *      by the count of deleted rows Postgres keeps for it: deletes and a
 *      cascade's count, and updates do not.
 *
 * Opt in with RUN_POSTGRES_INVENTORY_MIRROR_TESTS=true against a Postgres
 * migrated to the current head — the Postgres Schema Drift workflow's
 * database right after its drift check. The NetworkDevice, NetworkSite,
 * NetworkDeviceRole, CloudResource and InventoryItem STRUCTURES are cloned
 * into a unique schema (search_path holds only that schema) that is dropped
 * afterwards. Credentials from DATABASE_USERNAME / DATABASE_PASSWORD,
 * database from INVENTORY_MIRROR_TEST_DATABASE_NAME or DATABASE_NAME,
 * endpoint from INVENTORY_MIRROR_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe =
  process.env["RUN_POSTGRES_INVENTORY_MIRROR_TESTS"] === "true"
    ? describe
    : describe.skip;

const TABLES: Array<string> = [
  "NetworkDevice",
  "NetworkSite",
  "NetworkDeviceRole",
  "CloudResource",
  "InventoryItem",
];

// Columns a fixture row must fill; every other NOT NULL is relaxed.
const KEPT_NOT_NULL: Array<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "version",
  "projectId",
];

const PROJECT_ID: ObjectID = ObjectID.generate();

function sourceFor(resourceType: string): ErasedInventorySource {
  const source: ErasedInventorySource | undefined = INVENTORY_SOURCES.find(
    (candidate: ErasedInventorySource) => {
      return candidate.resourceType === resourceType;
    },
  );
  if (!source) {
    throw new Error(`No inventory source for ${resourceType}`);
  }
  return source;
}

describePostgres("inventory mirror reconcile against Postgres", () => {
  const schema: string = `inventory_mirror_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["INVENTORY_MIRROR_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["INVENTORY_MIRROR_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["INVENTORY_MIRROR_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: { options: `-c search_path=${schema}` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    for (const table of TABLES) {
      await database.query(
        `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
      );
      const columns: Array<{ column_name: string }> = await database.query(
        `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'`,
        [schema, table],
      );
      for (const column of columns) {
        if (!KEPT_NOT_NULL.includes(column.column_name)) {
          await database.query(
            `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }
    }
    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    /*
     * A failed mirror write is caught and logged at error, not thrown —
     * that is the reconcile's design. So a Postgres rejection would show
     * up here as a quiet zero; failing on any error log makes it loud.
     */
    jest.spyOn(logger, "error").mockImplementation((message: unknown) => {
      throw new Error(`reconcile logged an error: ${String(message)}`);
    });
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);
    // The only side effects that leave Postgres.
    jest
      .spyOn(InventoryItemService, "onTriggerRealtime")
      .mockResolvedValue(undefined);
    jest
      .spyOn(InventoryItemService, "onTriggerWorkflow")
      .mockResolvedValue(undefined);
    for (const table of TABLES) {
      await database.query(`DELETE FROM "${schema}"."${table}"`);
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  const DEVICE_ID: ObjectID = ObjectID.generate();

  async function insertPolledSwitch(): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."NetworkDevice"
         ("_id", "projectId", "name", "slug", "hostname", "dnsName",
          "macAddress", "vendor", "deviceModel", "serialNumber",
          "firmwareVersion", "softwareVersion", "sysDescr", "isArchived",
          "version")
       VALUES ($1, $2, 'core-sw-01', 'core-sw-01', '10.20.0.1',
               'core-sw-01.corp.example.com', '00:1b:54:c2:7a:01', 'Cisco',
               'WS-C3850-48P', 'FOC1840X0AB', '16.12.4', '16.12.04',
               'Cisco IOS Software, Catalyst L3 Switch Software, Version 16.12.4',
               false, 1)`,
      [DEVICE_ID.toString(), PROJECT_ID.toString()],
    );
  }

  async function setDeviceColumn(
    column: string,
    value: string | null,
  ): Promise<void> {
    await database.query(
      `UPDATE "${schema}"."NetworkDevice" SET "${column}" = $1 WHERE "_id" = $2`,
      [value, DEVICE_ID.toString()],
    );
  }

  async function mirroredBag(): Promise<JSONObject> {
    const rows: Array<{ descriptiveAttributes: JSONObject }> =
      await database.query(
        `SELECT "descriptiveAttributes" FROM "${schema}"."InventoryItem"
         WHERE "resourceId" = $1`,
        [DEVICE_ID.toString()],
      );
    expect(rows).toHaveLength(1);
    return rows[0]!.descriptiveAttributes;
  }

  async function syncNetwork(): Promise<InventorySyncResult> {
    return syncInventorySource(sourceFor("NetworkDevice"));
  }

  test("a polled switch is mirrored with its full asset bag", async () => {
    await insertPolledSwitch();

    const result: InventorySyncResult = await syncNetwork();
    expect(result).toEqual({ created: 1, updated: 0, deleted: 0, archived: 0 });

    expect(await mirroredBag()).toEqual({
      "net.device.hostname": "10.20.0.1",
      "net.device.dns_name": "core-sw-01.corp.example.com",
      // No sysName yet: its DNS name names it - never the IP address.
      "host.name": "core-sw-01.corp.example.com",
      "host.ip": "10.20.0.1",
      "host.mac": "00-1B-54-C2-7A-01",
      "device.manufacturer": "Cisco",
      "device.model.name": "WS-C3850-48P",
      "host.serial_number": "FOC1840X0AB",
      "device.firmware.version": "16.12.4",
      "os.name": "Cisco IOS",
      "os.version": "16.12.04",
      "os.description":
        "Cisco IOS Software, Catalyst L3 Switch Software, Version 16.12.4",
      "device.type": "Switch",
    });
  });

  test("jsonb really does hand the bag back in a different key order", async () => {
    /*
     * Pins the premise of the drift fix, so the steady-state test below
     * cannot pass for the wrong reason.
     */
    await insertPolledSwitch();
    await syncNetwork();

    const device: NetworkDevice = new NetworkDevice();
    device.name = "core-sw-01";
    device.hostname = "10.20.0.1";
    device.dnsName = "core-sw-01.corp.example.com";
    device.macAddress = "00:1b:54:c2:7a:01";
    device.vendor = "Cisco";
    device.deviceModel = "WS-C3850-48P";
    device.serialNumber = "FOC1840X0AB";
    device.firmwareVersion = "16.12.4";
    device.softwareVersion = "16.12.04";
    device.sysDescr =
      "Cisco IOS Software, Catalyst L3 Switch Software, Version 16.12.4";

    const built: JSONObject = describeNetworkDevice(device) as JSONObject;
    const readBack: JSONObject = await mirroredBag();

    expect(readBack).toEqual(built);
    expect(Object.keys(readBack)).not.toEqual(Object.keys(built));
    // The comparison the drift check used to make.
    expect(JSON.stringify(readBack)).not.toBe(JSON.stringify(built));
  });

  test("a second pass over an unchanged switch writes nothing", async () => {
    await insertPolledSwitch();
    await syncNetwork();

    const before: Array<{ version: number; updatedAt: Date }> =
      await database.query(
        `SELECT "version", "updatedAt" FROM "${schema}"."InventoryItem"`,
      );

    expect(await syncNetwork()).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
    });

    const after: Array<{ version: number; updatedAt: Date }> =
      await database.query(
        `SELECT "version", "updatedAt" FROM "${schema}"."InventoryItem"`,
      );
    expect(after).toEqual(before);
  });

  test("a cloud resource's four-key bag is steady too", async () => {
    await database.query(
      `INSERT INTO "${schema}"."CloudResource"
         ("_id", "projectId", "name", "resourceIdentifier", "cloudProvider",
          "cloudRegion", "cloudAccountId", "isArchived", "version")
       VALUES ($1, $2, 'i-0abc',
               'arn:aws:ec2:us-east-1:123456789012:instance/i-0abc', 'aws',
               'us-east-1', '123456789012', false, 1)`,
      [ObjectID.generate().toString(), PROJECT_ID.toString()],
    );

    const cloud: ErasedInventorySource = sourceFor("CloudResource");
    expect((await syncInventorySource(cloud)).created).toBe(1);
    expect(await syncInventorySource(cloud)).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
    });
  });

  test("a chassis swap reaches the card on the next pass", async () => {
    await insertPolledSwitch();
    await syncNetwork();

    await setDeviceColumn("serialNumber", "FOC2231Y0ZZ");
    await setDeviceColumn("firmwareVersion", "17.3.1");

    expect((await syncNetwork()).updated).toBe(1);
    const bag: JSONObject = await mirroredBag();
    expect(bag["host.serial_number"]).toBe("FOC2231Y0ZZ");
    expect(bag["device.firmware.version"]).toBe("17.3.1");
    // Nothing else moved.
    expect(bag["device.model.name"]).toBe("WS-C3850-48P");
  });

  /*
   * The mirror replaces the bag rather than merging into it, so a fact
   * that stops being known leaves the card instead of lingering.
   */
  test("a cleared MAC leaves the card", async () => {
    await insertPolledSwitch();
    await syncNetwork();

    await setDeviceColumn("macAddress", null);

    expect((await syncNetwork()).updated).toBe(1);
    const bag: JSONObject = await mirroredBag();
    expect(Object.keys(bag)).not.toContain("host.mac");
    expect(Object.keys(bag)).toHaveLength(12);
  });

  test("a device that was mirrored before its first walk fills in", async () => {
    await database.query(
      `INSERT INTO "${schema}"."NetworkDevice"
         ("_id", "projectId", "name", "slug", "hostname", "isArchived",
          "version")
       VALUES ($1, $2, 'core-sw-01', 'core-sw-01', '10.20.0.1', false, 1)`,
      [DEVICE_ID.toString(), PROJECT_ID.toString()],
    );
    await syncNetwork();
    expect(await mirroredBag()).toEqual({
      "net.device.hostname": "10.20.0.1",
      "host.ip": "10.20.0.1",
      // The naming convention ("-sw-") is all there is to type it by yet.
      "device.type": "Switch",
    });

    await setDeviceColumn("vendor", "Cisco");
    await setDeviceColumn("serialNumber", "FOC1840X0AB");

    expect((await syncNetwork()).updated).toBe(1);
    expect(await mirroredBag()).toEqual({
      "net.device.hostname": "10.20.0.1",
      "host.ip": "10.20.0.1",
      "device.manufacturer": "Cisco",
      "host.serial_number": "FOC1840X0AB",
      "device.type": "Switch",
    });
  });

  // --- issue #4569: the asset details that live in other tables ---

  async function insertSite(name: string): Promise<ObjectID> {
    const siteId: ObjectID = ObjectID.generate();
    await database.query(
      `INSERT INTO "${schema}"."NetworkSite" ("_id", "projectId", "name", "version")
       VALUES ($1, $2, $3, 1)`,
      [siteId.toString(), PROJECT_ID.toString(), name],
    );
    return siteId;
  }

  async function insertRole(
    key: string,
    name: string,
    projectId: ObjectID = PROJECT_ID,
  ): Promise<ObjectID> {
    const roleId: ObjectID = ObjectID.generate();
    await database.query(
      `INSERT INTO "${schema}"."NetworkDeviceRole" ("_id", "projectId", "key", "name", "version")
       VALUES ($1, $2, $3, $4, 1)`,
      [roleId.toString(), projectId.toString(), key, name],
    );
    return roleId;
  }

  async function insertMerakiMx(): Promise<void> {
    await database.query(
      `INSERT INTO "${schema}"."NetworkDevice"
         ("_id", "projectId", "name", "slug", "hostname", "sysName",
          "sysDescr", "sysObjectId", "vendor", "isArchived", "version")
       VALUES ($1, $2, 'UN0362WANRTR01', 'un0362wanrtr01', '10.241.124.1',
               'UN0362WANRTR01', 'Meraki MX85', '1.3.6.1.4.1.29671.2.110',
               'Cisco Meraki', false, 1)`,
      [DEVICE_ID.toString(), PROJECT_ID.toString()],
    );
  }

  test("the issue's Meraki MX is mirrored with its name, address, maker, model and type", async () => {
    await insertMerakiMx();
    await syncNetwork();

    expect(await mirroredBag()).toEqual({
      "net.device.hostname": "10.241.124.1",
      "host.name": "UN0362WANRTR01",
      "host.ip": "10.241.124.1",
      "device.manufacturer": "Cisco Meraki",
      "device.model.name": "MX85",
      "os.description": "Meraki MX85",
      // What its sysDescr names it (#5502).
      "os.name": "Meraki MX firmware",
      "device.type": "Firewall",
    });
  });

  test("the site the device is assigned to is joined in", async () => {
    await insertMerakiMx();
    const siteId: ObjectID = await insertSite("Store 0362");
    await setDeviceColumn("siteId", siteId.toString());
    await setDeviceColumn("sysLocation", "Back office");

    await syncNetwork();

    const bag: JSONObject = await mirroredBag();
    expect(bag["oneuptime.site.name"]).toBe("Store 0362");
    expect(bag["device.location"]).toBe("Back office");
  });

  test("the role an operator assigned names the device type", async () => {
    await insertMerakiMx();
    const roleId: ObjectID = await insertRole("router", "WAN Router");
    await setDeviceColumn("networkDeviceRoleId", roleId.toString());

    await syncNetwork();

    expect((await mirroredBag())["device.type"]).toBe("WAN Router");
  });

  test("the project's name for the classified role names the device type", async () => {
    await insertMerakiMx();
    await insertRole("firewall", "Security Appliance");
    // Another project's name for the same key never reaches this device.
    await insertRole("firewall", "Their Firewall", ObjectID.generate());

    await syncNetwork();

    expect((await mirroredBag())["device.type"]).toBe("Security Appliance");
  });

  test("a renamed site reaches the item on the next pass, and a steady one writes nothing", async () => {
    await insertMerakiMx();
    const siteId: ObjectID = await insertSite("Store 0362");
    await setDeviceColumn("siteId", siteId.toString());
    await syncNetwork();

    expect(await syncNetwork()).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
    });

    await database.query(
      `UPDATE "${schema}"."NetworkSite" SET "name" = 'Store 0362 (Riverside)' WHERE "_id" = $1`,
      [siteId.toString()],
    );

    expect((await syncNetwork()).updated).toBe(1);
    expect((await mirroredBag())["oneuptime.site.name"]).toBe(
      "Store 0362 (Riverside)",
    );
  });

  // --- issue #5185: what discovery read, in the device's jsonb column ---

  async function setDiscoveredDetails(details: JSONObject): Promise<void> {
    await database.query(
      `UPDATE "${schema}"."NetworkDevice" SET "discoveredDetails" = $1::jsonb WHERE "_id" = $2`,
      [JSON.stringify(details), DEVICE_ID.toString()],
    );
  }

  function scanReading(value: string, readAt: string): JSONObject {
    return {
      value: value,
      method: "snmp",
      readBy: {
        type: "discoveryScan",
        id: "80000000-0000-4000-8000-000000000001",
        name: "Store subnets",
      },
      readAt: readAt,
    };
  }

  test("a device its poll never walked is mirrored with what a discovery scan read", async () => {
    await database.query(
      `INSERT INTO "${schema}"."NetworkDevice"
         ("_id", "projectId", "name", "slug", "hostname", "isArchived",
          "version")
       VALUES ($1, $2, '10.20.12.7', '10-20-12-7', '10.20.12.7', false, 1)`,
      [DEVICE_ID.toString(), PROJECT_ID.toString()],
    );
    await setDiscoveredDetails({
      sysName: scanReading("edge-sw-07", "2026-10-23T07:00:00.000Z"),
      sysDescr: scanReading(
        "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)",
        "2026-10-23T07:00:00.000Z",
      ),
      sysObjectId: scanReading(
        "1.3.6.1.4.1.9.1.1208",
        "2026-10-23T07:00:00.000Z",
      ),
      sysLocation: scanReading(
        "Store 12, back office rack",
        "2026-10-23T07:00:00.000Z",
      ),
    });

    await syncNetwork();

    expect(await mirroredBag()).toEqual({
      "net.device.hostname": "10.20.12.7",
      "host.name": "edge-sw-07",
      "host.ip": "10.20.12.7",
      "device.manufacturer": "Cisco",
      "os.name": "Cisco IOS",
      "os.version": "15.2(7)E8",
      "os.description":
        "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)",
      "device.type": "Switch",
      "device.location": "Store 12, back office rack",
    });

    // The jsonb read back is steady: a second pass writes nothing.
    expect(await syncNetwork()).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
    });
  });

  test("a value saved on the device stays on the item, whatever a scan read", async () => {
    await insertPolledSwitch();
    // Never walked: the switch's columns were saved, not polled.
    await setDiscoveredDetails({
      sysDescr: scanReading(
        "Some other description",
        "2026-10-23T07:00:00.000Z",
      ),
    });

    await syncNetwork();

    expect((await mirroredBag())["os.description"]).toBe(
      "Cisco IOS Software, Catalyst L3 Switch Software, Version 16.12.4",
    );
  });

  test("the mirrored row is still read back through the service", async () => {
    await insertPolledSwitch();
    await syncNetwork();

    const item: InventoryItem | null = await InventoryItemService.findOneBy({
      query: { resourceId: DEVICE_ID },
      select: { descriptiveAttributes: true, displayName: true },
      props: { isRoot: true },
    });

    expect(item?.displayName).toBe("core-sw-01");
    expect(item?.descriptiveAttributes?.["host.serial_number"]).toBe(
      "FOC1840X0AB",
    );
  });

  /*
   * Keyset pages - each a range of the primary key after the last row read
   * - on the real tables, past a page boundary.
   *
   * More than a page of devices, inserted by one statement so they share
   * their createdAt (the tie the OFFSET pages' creation-time order had to
   * break), is read whole and each device once, by the source's own query;
   * a device created mid-pass ahead of the cursor is read once, one behind
   * it is left for the next pass.
   */
  test("a fleet of more than a page is read in keyset pages, each device once", async () => {
    const devices: number = INVENTORY_SYNC_PAGE_SIZE + 234;

    await database.query(
      `INSERT INTO "${schema}"."NetworkDevice"
         ("_id", "projectId", "name", "slug", "hostname", "isArchived",
          "version")
       SELECT gen_random_uuid(), $1, 'access-sw-' || g, 'access-sw-' || g,
              '10.' || (g / 256) || '.' || (g % 256) || '.1', false, 1
         FROM generate_series(1, $2::int) AS g`,
      [PROJECT_ID.toString(), devices],
    );

    const source: ErasedInventorySource = sourceFor("NetworkDevice");
    const read: Array<string> = [];
    const cursors: Array<string | undefined> = [];
    let afterId: ObjectID | undefined = undefined;

    for (;;) {
      cursors.push(afterId?.toString());
      const page: InventorySourcePage = await source.fetchPage({
        afterId,
        limit: INVENTORY_SYNC_PAGE_SIZE,
      });

      read.push(
        ...page.rows.map((row: InventoryRowProjection): string => {
          return row.id.toString();
        }),
      );

      if (cursors.length === 1) {
        // Created during the pass: one behind the cursor, one ahead of it.
        await database.query(
          `INSERT INTO "${schema}"."NetworkDevice"
             ("_id", "projectId", "name", "slug", "hostname", "isArchived",
              "version")
           VALUES ('00000000-0000-4000-8000-000000000000', $1, 'behind', 'behind', '10.9.9.1', false, 1),
                  ('ffffffff-ffff-4fff-bfff-ffffffffffff', $1, 'ahead', 'ahead', '10.9.9.2', false, 1)`,
          [PROJECT_ID.toString()],
        );
      }

      if (page.readCount < INVENTORY_SYNC_PAGE_SIZE || !page.lastId) {
        break;
      }

      afterId = page.lastId;
    }

    expect(cursors).toHaveLength(2);
    expect(read).toHaveLength(devices + 1);
    expect(new Set(read).size).toBe(devices + 1);
    expect(read).toContain("ffffffff-ffff-4fff-bfff-ffffffffffff");
    expect(read).not.toContain("00000000-0000-4000-8000-000000000000");

    // In primary-key order, as Postgres orders a uuid.
    const inOrder: Array<{ id: string }> = await database.query(
      `SELECT "_id"::text AS "id" FROM "${schema}"."NetworkDevice"
        WHERE "_id" <> '00000000-0000-4000-8000-000000000000'
        ORDER BY "_id"`,
    );
    expect(read).toEqual(
      inOrder.map((row: { id: string }): string => {
        return row.id;
      }),
    );
  });

  /*
   * The reverse pass's pages are ranges of the index on mirrored rows by
   * type: nothing else on the table leads with entityType, so a page would
   * otherwise walk the primary key through every type's rows.
   */
  test("the migrated registry has the reverse pass's index: mirrored rows by type, then key", async () => {
    const indexes: Array<{ indexdef: string }> = await database.query(
      `SELECT indexdef FROM pg_indexes
        WHERE schemaname = 'public' AND tablename = 'InventoryItem'
          AND indexname = 'IDX_5ba328d0cab9ac05fec674827e'`,
    );

    expect(indexes).toHaveLength(1);
    expect(indexes[0]!.indexdef).toContain('("entityType", _id)');
    expect(indexes[0]!.indexdef).toContain(
      "WHERE ((source)::text = 'inventory'::text)",
    );
  });

  /*
   * And the reverse pass, past a page boundary: when a fleet goes by a
   * cascade no hook sees, its registry rows are paged by key and removed a
   * page at a time - all but the one someone typed a value into, which is
   * archived.
   */
  test("more than a page of orphaned registry rows is removed across pages, and one with a typed value archived", async () => {
    const orphans: number = INVENTORY_SYNC_PAGE_SIZE + 234;

    await database.query(
      `INSERT INTO "${schema}"."InventoryItem"
         ("_id", "projectId", "entityType", "source", "entityKey",
          "resourceType", "resourceId", "version")
       SELECT gen_random_uuid(), $1, $2, $3, 'gone-' || g, 'NetworkDevice',
              gen_random_uuid(), 1
         FROM generate_series(1, $4::int) AS g`,
      [
        PROJECT_ID.toString(),
        sourceFor("NetworkDevice").entityType,
        "inventory",
        orphans,
      ],
    );
    await database.query(
      `UPDATE "${schema}"."InventoryItem" SET "customFields" = $1::jsonb
        WHERE "entityKey" = 'gone-7'`,
      [JSON.stringify({ "Serial Number": "FOC1840X0AB" })],
    );

    expect(await syncNetwork()).toEqual({
      created: 0,
      updated: 0,
      deleted: orphans - 1,
      archived: 1,
    });

    const left: Array<{ entityKey: string; isArchived: boolean }> =
      await database.query(
        `SELECT "entityKey", "isArchived" FROM "${schema}"."InventoryItem"`,
      );
    expect(left).toEqual([{ entityKey: "gone-7", isArchived: true }]);

    // The next pass leaves the archived one as it is.
    expect(await syncNetwork()).toEqual({
      created: 0,
      updated: 0,
      deleted: 0,
      archived: 0,
    });
  });

  /*
   * #12160: a table's orphans are swept only when Postgres has counted a
   * row deleted from it since the table's last complete sweep
   * (readDeletedRowCount). These pin that count on a real Postgres:
   *   - a DELETE counts, and so does a cascade's;
   *   - an update or an archive does not;
   *   - a table Postgres does not know has no count, and so is swept.
   * They use a NetworkDevice table of their own, on one connection. A
   * backend hands its counts to the statistics as it goes idle, at most
   * once a second, so each read first asks it to hand them over at once
   * (pg_stat_force_next_flush, Docs/migrations/README.md).
   */
  describe("the deleted-row count a table's orphan sweep goes by", () => {
    const countsSchema: string = `${schema}_counts`;
    let counting: DataSource;

    beforeAll(async () => {
      counting = new DataSource({
        type: "postgres",
        host: process.env["INVENTORY_MIRROR_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["INVENTORY_MIRROR_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["INVENTORY_MIRROR_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema: countsSchema,
        synchronize: false,
        // One connection: its counts are flushed before it answers.
        extra: { options: `-c search_path=${countsSchema}`, max: 1 },
      });
      await counting.initialize();
      await counting.query(`CREATE SCHEMA "${countsSchema}"`);
      await counting.query(
        `CREATE TABLE "${countsSchema}"."NetworkDevice" (LIKE public."NetworkDevice" INCLUDING ALL)`,
      );
      const columns: Array<{ column_name: string }> = await counting.query(
        `SELECT column_name FROM information_schema.columns
         WHERE table_schema = $1 AND table_name = 'NetworkDevice'
           AND is_nullable = 'NO'`,
        [countsSchema],
      );
      for (const column of columns) {
        if (!KEPT_NOT_NULL.includes(column.column_name)) {
          await counting.query(
            `ALTER TABLE "${countsSchema}"."NetworkDevice" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
          );
        }
      }
      // A project whose deletion takes its devices with it, as Project's does.
      await counting.query(
        `CREATE TABLE "${countsSchema}"."CountedProject" ("_id" uuid PRIMARY KEY)`,
      );
      await counting.query(
        `ALTER TABLE "${countsSchema}"."NetworkDevice"
           ADD CONSTRAINT "FK_COUNTED_DEVICE_PROJECT" FOREIGN KEY ("projectId")
           REFERENCES "${countsSchema}"."CountedProject" ("_id") ON DELETE CASCADE`,
      );
    });

    afterAll(async () => {
      if (counting?.isInitialized) {
        await counting.query(`DROP SCHEMA IF EXISTS "${countsSchema}" CASCADE`);
        await counting.destroy();
      }
    });

    beforeEach(async () => {
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(counting);
      await counting.query(`DELETE FROM "${countsSchema}"."NetworkDevice"`);
      await counting.query(`DELETE FROM "${countsSchema}"."CountedProject"`);
    });

    // What the mirror reads for the table, every count so far flushed.
    async function deletedRowCount(
      resourceType: string = "NetworkDevice",
    ): Promise<string | null> {
      await counting.query("SELECT pg_stat_force_next_flush()");
      await counting.query("SELECT pg_stat_clear_snapshot()");
      return sourceFor(resourceType).readDeletedRowCount!();
    }

    async function addProjectWithDevices(
      count: number,
    ): Promise<{ projectId: string; deviceIds: Array<string> }> {
      const projectId: string = ObjectID.generate().toString();
      await counting.query(
        `INSERT INTO "${countsSchema}"."CountedProject" ("_id") VALUES ($1)`,
        [projectId],
      );
      const deviceIds: Array<string> = [];
      for (let index: number = 0; index < count; index++) {
        const id: string = ObjectID.generate().toString();
        await counting.query(
          `INSERT INTO "${countsSchema}"."NetworkDevice"
             ("_id", "projectId", "name", "slug", "isArchived", "version")
           VALUES ($1, $2, $3, $3, false, 1)`,
          [id, projectId, `switch-${index}`],
        );
        deviceIds.push(id);
      }
      return { projectId, deviceIds };
    }

    test("each row deleted from the table is counted; a row renamed or archived is not", async () => {
      const { deviceIds } = await addProjectWithDevices(3);
      const [renamed, archived, deleted] = deviceIds as [
        string,
        string,
        string,
      ];
      const before: number = Number(await deletedRowCount());

      await counting.query(
        `UPDATE "${countsSchema}"."NetworkDevice" SET "name" = 'core-sw-02' WHERE "_id" = $1`,
        [renamed],
      );
      await counting.query(
        `UPDATE "${countsSchema}"."NetworkDevice" SET "isArchived" = true WHERE "_id" = $1`,
        [archived],
      );
      expect(Number(await deletedRowCount())).toBe(before);

      await counting.query(
        `DELETE FROM "${countsSchema}"."NetworkDevice" WHERE "_id" = $1`,
        [deleted],
      );
      expect(Number(await deletedRowCount())).toBe(before + 1);
    });

    test("so is each row a cascade deletes: a deleted project's devices, which no service hook sees", async () => {
      const { projectId } = await addProjectWithDevices(2);
      const before: number = Number(await deletedRowCount());

      await counting.query(
        `DELETE FROM "${countsSchema}"."CountedProject" WHERE "_id" = $1`,
        [projectId],
      );

      expect(
        await counting.query(
          `SELECT count(*)::int AS "left" FROM "${countsSchema}"."NetworkDevice"`,
        ),
      ).toEqual([{ left: 0 }]);
      expect(Number(await deletedRowCount())).toBe(before + 2);
    });

    test("a table Postgres does not know has no count, so its orphans are swept", async () => {
      // Only this schema's NetworkDevice is on the connection's search path.
      expect(await deletedRowCount("DockerHost")).toBeNull();
    });
  });
});
