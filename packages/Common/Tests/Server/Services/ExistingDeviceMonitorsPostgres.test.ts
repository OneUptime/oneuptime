import Entities from "../../../Models/DatabaseModels/Index";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorTemplate from "../../../Models/DatabaseModels/MonitorTemplate";
import NetworkDevice from "../../../Models/DatabaseModels/NetworkDevice";
import NetworkDeviceAutoImportRule from "../../../Models/DatabaseModels/NetworkDeviceAutoImportRule";
import NetworkDeviceDiscoveryScan, {
  DiscoveredNetworkDevice,
} from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import {
  CREATE_INSERT_TRIGGER,
  CREATE_MONITOR_NETWORK_DEVICE_IDS_FUNCTION,
  CREATE_SYNC_FUNCTION,
  CREATE_UPDATE_TRIGGER,
} from "../../../Server/Infrastructure/Postgres/SchemaMigrations/1809163000000-AddMonitorNetworkDevice";
import Semaphore, {
  SemaphoreMutex,
} from "../../../Server/Infrastructure/Semaphore";
import Queue from "../../../Server/Infrastructure/Queue";
import DatabaseService from "../../../Server/Services/DatabaseService";
import NetworkDeviceAutoImportRuleEngineService from "../../../Server/Services/NetworkDeviceAutoImportRuleEngineService";
import NetworkDeviceAutoImportRuleService from "../../../Server/Services/NetworkDeviceAutoImportRuleService";
import NetworkDeviceDiscoveryScanService from "../../../Server/Services/NetworkDeviceDiscoveryScanService";
import logger from "../../../Server/Utils/Logger";
import DiscoveryImportRunner from "../../../Server/Utils/NetworkDiscovery/DiscoveryImportRunner";
import ProductAnalytics from "../../../Server/Utils/ProductAnalytics";
import WorkspaceActionAuthorization from "../../../Server/Utils/Workspace/WorkspaceActionAuthorization";
import NetworkDeviceDiscoveryImport from "../../../Models/DatabaseModels/NetworkDeviceDiscoveryImport";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import OneUptimeDate from "../../../Types/Date";
import {
  DiscoveryImportDeviceOutcome,
  DiscoveryImportHostResult,
  DiscoveryImportMonitorOutcome,
  DiscoveryImportStatus,
  readDiscoveryImportHostResults,
} from "../../../Types/NetworkDevice/DiscoveryImport";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import { AutoImportRuleRunResult } from "../../../Types/NetworkAutomation/RuleRunResult";
import NetworkDeviceMonitoringMethod from "../../../Types/NetworkDevice/NetworkDeviceMonitoringMethod";
import ObjectID from "../../../Types/ObjectID";
import { dropSchemaOneTableAtATime } from "../../Helpers/DropSchemaOneTableAtATime";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, QueryRunner } from "typeorm";

/*
 * DEVICES ALREADY IN NETWORK DEVICES GET THEIR MONITORS (OneUptime issue
 * #10990), ON A MIGRATED POSTGRES.
 *
 * Opt in with RUN_POSTGRES_EXISTING_DEVICE_MONITORS_TESTS=true against a
 * database the registered migrations have been applied to, e.g. from
 * packages/Common:
 *
 *   RUN_POSTGRES_EXISTING_DEVICE_MONITORS_TESTS=true \
 *   EXISTING_DEVICE_MONITORS_TEST_DATABASE_HOST=127.0.0.1 \
 *   EXISTING_DEVICE_MONITORS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/Services/ExistingDeviceMonitorsPostgres.test.ts --forceExit
 *
 * Every table is copied from public into a schema of its own, dropped
 * afterwards; every row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_EXISTING_DEVICE_MONITORS_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

describePostgres(
  "devices already in Network Devices get their monitors (#10990)",
  () => {
    const schema: string = `existing_device_monitors_${ObjectID.generate()
      .toString()
      .split("-")
      .join("")}`;

    let database: DataSource;

    let projectId: ObjectID;
    let probeId: ObjectID;
    let operationalStatusId: ObjectID;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["EXISTING_DEVICE_MONITORS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["EXISTING_DEVICE_MONITORS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["EXISTING_DEVICE_MONITORS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: {
          options: `-c search_path=${schema},public`,
          max: 4,
        },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      const tables: Array<string> = (
        await database.query(
          `SELECT table_name FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' AND table_name <> 'migrations'`,
        )
      ).map((row: { table_name: string }): string => {
        return row.table_name;
      });

      for (const table of tables) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      /*
       * The triggers that keep MonitorNetworkDevice from every monitor's
       * steps: a copied table has no triggers, and the monitors watching a
       * device are read through this table (DeviceMonitorDuplicateCheck).
       * Created unqualified, they land in this schema, first on the path.
       */
      for (const statement of [
        CREATE_MONITOR_NETWORK_DEVICE_IDS_FUNCTION,
        CREATE_SYNC_FUNCTION,
        CREATE_INSERT_TRIGGER,
        CREATE_UPDATE_TRIGGER,
      ]) {
        await database.query(statement);
      }
    }, 600000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await dropSchemaOneTableAtATime(database, schema);
        await database.destroy();
      }
    }, 600000);

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest.spyOn(Semaphore, "lock").mockImplementation((async () => {
        return {} as SemaphoreMutex;
      }) as never);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);
      jest.spyOn(ProductAnalytics, "captureForUser").mockReturnValue(undefined);

      projectId = ObjectID.generate();
      probeId = ObjectID.generate();
      operationalStatusId = ObjectID.generate();

      await database.query(
        `INSERT INTO "${schema}"."Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Meraki fleet', $2)`,
        [projectId.toString(), `meraki-fleet-${projectId.toString()}`],
      );
      await database.query(
        `INSERT INTO "${schema}"."MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority") VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', true, false, 0)`,
        [
          operationalStatusId.toString(),
          projectId.toString(),
          `operational-${operationalStatusId.toString()}`,
        ],
      );
      await database.query(
        `INSERT INTO "${schema}"."Probe" ("_id", "version", "projectId", "key", "name", "slug", "probeVersion") VALUES ($1, 1, $2, $3, 'Branch probe', $4, '1.0.0')`,
        [
          probeId.toString(),
          projectId.toString(),
          ObjectID.generate().toString(),
          `branch-probe-${probeId.toString()}`,
        ],
      );
    });

    afterEach(async () => {
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 1500);
      });
      jest.restoreAllMocks();
    });

    const networkDeviceSteps: () => MonitorSteps = (): MonitorSteps => {
      const step: MonitorStep = new MonitorStep();
      step.data!.networkDeviceMonitor = {
        networkDeviceId: ObjectID.generate().toString(),
        monitorInterfaces: true,
        collectEndpoints: false,
        oids: [],
      };

      const steps: MonitorSteps = new MonitorSteps();
      steps.data = {
        monitorStepsInstanceArray: [step],
        defaultMonitorStatusId: operationalStatusId,
      };
      return steps;
    };

    const saveTemplate: (name: string) => Promise<MonitorTemplate> = async (
      name: string,
    ): Promise<MonitorTemplate> => {
      const template: MonitorTemplate = new MonitorTemplate();
      template.projectId = projectId;
      template.templateName = name;
      template.slug = `${name.toLowerCase().split(" ").join("-")}-${ObjectID.generate().toString()}`;
      template.monitorName = name;
      template.monitorType = MonitorType.NetworkDevice;
      template.monitorSteps = networkDeviceSteps();
      template.monitoringInterval = "*/5 * * * *";
      return await database.manager.save(template);
    };

    const saveDevice: (data: {
      name: string;
      address: string;
    }) => Promise<NetworkDevice> = async (data: {
      name: string;
      address: string;
    }): Promise<NetworkDevice> => {
      const device: NetworkDevice = new NetworkDevice();
      device.projectId = projectId;
      device.name = data.name;
      device.slug = `${data.name.toLowerCase()}-${ObjectID.generate().toString()}`;
      device.hostname = data.address;
      device.probeId = probeId;
      device.monitoringMethod = NetworkDeviceMonitoringMethod.Probe;
      return await database.manager.save(device);
    };

    const saveScan: (
      hosts: Array<DiscoveredNetworkDevice>,
    ) => Promise<NetworkDeviceDiscoveryScan> = async (
      hosts: Array<DiscoveredNetworkDevice>,
    ): Promise<NetworkDeviceDiscoveryScan> => {
      const scan: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan();
      scan.projectId = projectId;
      scan.probeId = probeId;
      scan.name = "Switch Discovery";
      scan.cidr = "10.20.0.0/24";
      scan.status = "Completed" as never;
      scan.startedAt = OneUptimeDate.getSomeMinutesAgo(30);
      scan.completedAt = OneUptimeDate.getSomeMinutesAgo(20);
      scan.autoImportProcessedAt = OneUptimeDate.getSomeMinutesAgo(19);
      scan.discoveredDevices = hosts;
      scan.snmpVersion = "V2c" as never;
      scan.snmpCommunityString = "public";
      scan.snmpPort = 161;
      return await database.manager.save(scan);
    };

    const saveRule: (
      template: MonitorTemplate,
    ) => Promise<NetworkDeviceAutoImportRule> = async (
      template: MonitorTemplate,
    ): Promise<NetworkDeviceAutoImportRule> => {
      const rule: NetworkDeviceAutoImportRule =
        new NetworkDeviceAutoImportRule();
      rule.projectId = projectId;
      rule.name = "Switch";
      rule.isEnabled = true;
      rule.isExclusion = false;
      rule.ipMatchTarget = "10.20.0.0/24";
      rule.monitorTemplateId = template.id!;
      return await database.manager.save(rule);
    };

    const monitorsOf: (deviceId: ObjectID) => Promise<Array<Monitor>> = async (
      deviceId: ObjectID,
    ): Promise<Array<Monitor>> => {
      return await database.manager.find(Monitor, {
        where: {
          projectId: projectId,
          autoProvisionedNetworkDeviceId: deviceId,
        } as never,
      });
    };

    /*
     * A Network Device monitor already watching a device, written as a row
     * so the triggers record which device its steps watch, as they do for
     * every monitor saved: one a person made (no provenance), one an import
     * made (made for the device), from a template or from none.
     */
    const insertDeviceMonitor: (data: {
      name: string;
      deviceId: ObjectID;
      monitorTemplateId?: ObjectID | undefined;
      madeForDeviceId?: ObjectID | undefined;
    }) => Promise<ObjectID> = async (data: {
      name: string;
      deviceId: ObjectID;
      monitorTemplateId?: ObjectID | undefined;
      madeForDeviceId?: ObjectID | undefined;
    }): Promise<ObjectID> => {
      const id: ObjectID = ObjectID.generate();
      const step: MonitorStep = new MonitorStep();
      step.data!.networkDeviceMonitor = {
        networkDeviceId: data.deviceId.toString(),
        monitorInterfaces: true,
        collectEndpoints: false,
        oids: [],
      };
      const steps: MonitorSteps = new MonitorSteps();
      steps.data = {
        monitorStepsInstanceArray: [step],
        defaultMonitorStatusId: operationalStatusId,
      };

      await database.query(
        `INSERT INTO "${schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "monitorTemplateId", "autoProvisionedNetworkDeviceId") VALUES ($1, 1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9)`,
        [
          id.toString(),
          projectId.toString(),
          data.name,
          `${data.name.toLowerCase().split(" ").join("-")}-${id.toString()}`,
          MonitorType.NetworkDevice,
          operationalStatusId.toString(),
          JSON.stringify(steps.toJSON()),
          data.monitorTemplateId?.toString() || null,
          data.madeForDeviceId?.toString() || null,
        ],
      );

      return id;
    };

    // Every Network Device monitor whose steps watch the device.
    const watchingMonitorsOf: (
      deviceId: ObjectID,
    ) => Promise<
      Array<{ monitorId: string; monitorTemplateId: string | null }>
    > = async (
      deviceId: ObjectID,
    ): Promise<
      Array<{ monitorId: string; monitorTemplateId: string | null }>
    > => {
      return await database.query(
        `SELECT m."_id" AS "monitorId", m."monitorTemplateId" FROM "${schema}"."MonitorNetworkDevice" w JOIN "${schema}"."Monitor" m ON m."_id" = w."monitorId" WHERE w."networkDeviceId" = $1 AND m."deletedAt" IS NULL ORDER BY m."createdAt"`,
        [deviceId.toString()],
      );
    };

    const hostOf: (device: NetworkDevice) => DiscoveredNetworkDevice = (
      device: NetworkDevice,
    ): DiscoveredNetworkDevice => {
      return {
        ipAddress: device.hostname!,
        sysName: device.name!,
        sysDescr: "Meraki MS120-48LP Cloud Managed PoE Switch",
        snmpReachable: true,
      } as DiscoveredNetworkDevice;
    };

    test("Run Now gives the devices a scan already added their template's monitor", async () => {
      const template: MonitorTemplate = await saveTemplate(
        "Enterprise Switch Monitoring",
      );
      const devices: Array<NetworkDevice> = [];

      for (let index: number = 1; index <= 3; index++) {
        devices.push(
          await saveDevice({
            name: `RRKLCRLANSWI0${index}`,
            address: `10.20.0.${index}`,
          }),
        );
      }

      await saveScan(devices.map(hostOf));

      const rule: NetworkDeviceAutoImportRule = await saveRule(template);

      const result: AutoImportRuleRunResult =
        await NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans(
          {
            ruleId: rule.id!,
            projectId: projectId,
            isDryRun: false,
          },
        );

      expect(result).toMatchObject({
        hostsMatched: 3,
        hostsSkippedAlreadyRegistered: 3,
        devicesCreated: 0,
        monitorsCreated: 3,
        monitorsSkippedAlreadyExisting: 0,
        monitorsFailed: 0,
      });

      for (const device of devices) {
        const made: Array<Monitor> = await monitorsOf(device.id!);

        expect(made).toHaveLength(1);
        expect(made[0]!.monitorTemplateId?.toString()).toBe(
          template.id!.toString(),
        );
      }
    }, 120000);

    /*
     * THE SKIP (#10990). A device that already has a Network Device monitor
     * - one a person made for one OID, or one whose template was deleted
     * since (the foreign key sets monitorTemplateId to NULL) - has no monitor
     * from the rule's template. The engine counted any such monitor as the
     * device's monitor and skipped every template for it, for good. Only a
     * monitor from the same template is a duplicate, however it was made.
     */
    test("a device's other monitors never stop its template's monitor; one from the template does", async () => {
      const template: MonitorTemplate = await saveTemplate(
        "Enterprise Switch Monitoring",
      );
      const retired: MonitorTemplate = await saveTemplate("Old Switch Health");

      const handMadeDevice: NetworkDevice = await saveDevice({
        name: "NHOLCRLANSWI01",
        address: "10.20.0.11",
      });
      const orphanedDevice: NetworkDevice = await saveDevice({
        name: "NHOLCRLANSWI02",
        address: "10.20.0.12",
      });
      const monitoredDevice: NetworkDevice = await saveDevice({
        name: "IRVLCRLANSWI01",
        address: "10.20.0.13",
      });
      const linkedDevice: NetworkDevice = await saveDevice({
        name: "IRVLCRLANSWI02",
        address: "10.20.0.14",
      });

      // A person's monitor for one OID: no template.
      await insertDeviceMonitor({
        name: "NHOLCRLANSWI01 uplink errors",
        deviceId: handMadeDevice.id!,
      });

      // An earlier import's monitor, from a template since deleted.
      await insertDeviceMonitor({
        name: "NHOLCRLANSWI02 - Old Switch Health",
        deviceId: orphanedDevice.id!,
        monitorTemplateId: retired.id!,
        madeForDeviceId: orphanedDevice.id!,
      });
      await database.query(
        `DELETE FROM "${schema}"."MonitorTemplate" WHERE "_id" = $1`,
        [retired.id!.toString()],
      );
      await database.query(
        `UPDATE "${schema}"."Monitor" SET "monitorTemplateId" = NULL WHERE "monitorTemplateId" = $1`,
        [retired.id!.toString()],
      );

      // An import's monitor from the rule's own template.
      await insertDeviceMonitor({
        name: "IRVLCRLANSWI01 - Enterprise Switch Monitoring",
        deviceId: monitoredDevice.id!,
        monitorTemplateId: template.id!,
        madeForDeviceId: monitoredDevice.id!,
      });

      /*
       * A person's monitor from the rule's own template - Create from
       * template on the Monitors page: linked to it, made for nobody, tied
       * to nobody, watching the device in its steps.
       */
      await insertDeviceMonitor({
        name: "IRVLCRLANSWI02 health",
        deviceId: linkedDevice.id!,
        monitorTemplateId: template.id!,
      });

      await saveScan(
        [handMadeDevice, orphanedDevice, monitoredDevice, linkedDevice].map(
          hostOf,
        ),
      );

      const rule: NetworkDeviceAutoImportRule = await saveRule(template);

      const dryRun: AutoImportRuleRunResult =
        await NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans(
          {
            ruleId: rule.id!,
            projectId: projectId,
            isDryRun: true,
          },
        );

      expect(dryRun).toMatchObject({
        hostsSkippedAlreadyRegistered: 4,
        monitorsWouldCreate: 2,
        monitorsSkippedAlreadyExisting: 2,
      });

      const result: AutoImportRuleRunResult =
        await NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans(
          {
            ruleId: rule.id!,
            projectId: projectId,
            isDryRun: false,
          },
        );

      expect(result).toMatchObject({
        hostsSkippedAlreadyRegistered: 4,
        devicesCreated: 0,
        monitorsCreated: 2,
        monitorsSkippedAlreadyExisting: 2,
        monitorsFailed: 0,
      });

      for (const device of [handMadeDevice, orphanedDevice]) {
        const fromTemplate: Array<Monitor> = (
          await monitorsOf(device.id!)
        ).filter((monitor: Monitor): boolean => {
          return (
            monitor.monitorTemplateId?.toString() === template.id!.toString()
          );
        });

        expect(fromTemplate).toHaveLength(1);
        // Beside the monitor it had, which is left as it was.
        expect(await watchingMonitorsOf(device.id!)).toHaveLength(2);
      }

      for (const device of [monitoredDevice, linkedDevice]) {
        const watching: Array<{
          monitorId: string;
          monitorTemplateId: string | null;
        }> = await watchingMonitorsOf(device.id!);

        expect(watching).toHaveLength(1);
        expect(watching[0]!.monitorTemplateId).toBe(template.id!.toString());
      }

      // Running it again makes nothing: every device has its monitor.
      const again: AutoImportRuleRunResult =
        await NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans(
          {
            ruleId: rule.id!,
            projectId: projectId,
            isDryRun: false,
          },
        );

      expect(again).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 4,
      });
    }, 180000);

    /*
     * CREATE MONITORS (#10990): Network > Devices > Bulk Actions. The
     * devices are selected on the Devices list - however they were added -
     * and the same import a scan's hosts go through gives each one the
     * template's monitor, as the person who asked, on the worker.
     */
    test("Create Monitors gives the selected devices their template's monitor, never a second one", async () => {
      const userId: ObjectID = ObjectID.generate();
      const permissions: Array<UserPermission> = [
        Permission.ReadNetworkDevice,
        Permission.CreateProjectMonitor,
        Permission.ReadMonitorTemplate,
      ].map((permission: Permission): UserPermission => {
        return {
          _type: "UserPermission",
          permission: permission,
          labelIds: [],
          isBlockPermission: false,
        };
      });
      const tenant: UserTenantAccessPermission = {
        _type: "UserTenantAccessPermission",
        projectId: projectId,
        permissions: permissions,
      };
      const personProps: DatabaseCommonInteractionProps = {
        tenantId: projectId,
        userId: userId,
        userTenantAccessPermission: { [projectId.toString()]: tenant },
        ...ON_HIGHEST_PLAN,
      };

      // The worker reads the person's permissions again; Redis queues the job.
      jest
        .spyOn(WorkspaceActionAuthorization, "getProjectMemberProps")
        .mockResolvedValue(personProps as never);
      jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);

      const template: MonitorTemplate = await saveTemplate(
        "Enterprise Switch Monitoring",
      );

      const plain: NetworkDevice = await saveDevice({
        name: "RRKLCRLANSWI01",
        address: "10.30.0.1",
      });
      const handMade: NetworkDevice = await saveDevice({
        name: "RRKLCRLANSWI02",
        address: "10.30.0.2",
      });
      const linked: NetworkDevice = await saveDevice({
        name: "UN1782LANSWI03",
        address: "10.30.0.3",
      });
      const camera: NetworkDevice = await saveDevice({
        name: "LOBBY-CAM",
        address: "10.30.0.9",
      });
      await database.query(
        `UPDATE "${schema}"."NetworkDevice" SET "monitoringMethod" = 'Monitor' WHERE "_id" = $1`,
        [camera.id!.toString()],
      );

      await insertDeviceMonitor({
        name: "RRKLCRLANSWI02 uplink errors",
        deviceId: handMade.id!,
      });
      // Create from template on the Monitors page: linked, watching the device.
      await insertDeviceMonitor({
        name: "UN1782LANSWI03 health",
        deviceId: linked.id!,
        monitorTemplateId: template.id!,
      });

      const selected: Array<string> = [plain, handMade, linked, camera].map(
        (device: NetworkDevice): string => {
          return device.id!.toString();
        },
      );

      const resultsOf: (
        row: NetworkDeviceDiscoveryImport,
      ) => Promise<Array<DiscoveryImportHostResult>> = async (
        row: NetworkDeviceDiscoveryImport,
      ): Promise<Array<DiscoveryImportHostResult>> => {
        const stored: NetworkDeviceDiscoveryImport | null =
          await database.manager.findOne(NetworkDeviceDiscoveryImport, {
            where: { _id: row.id!.toString() } as never,
          });

        expect(stored?.status).toBe(DiscoveryImportStatus.Completed);

        return readDiscoveryImportHostResults(stored?.results);
      };

      const outcomeOf: (
        results: Array<DiscoveryImportHostResult>,
        device: NetworkDevice,
      ) => DiscoveryImportMonitorOutcome = (
        results: Array<DiscoveryImportHostResult>,
        device: NetworkDevice,
      ): DiscoveryImportMonitorOutcome => {
        return results.find((result: DiscoveryImportHostResult): boolean => {
          return result.existingDeviceId === device.id!.toString();
        })!.monitor;
      };

      const first: NetworkDeviceDiscoveryImport =
        await DiscoveryImportRunner.startFromDevices({
          projectId: projectId,
          props: personProps,
          deviceIds: selected,
          monitorTemplateId: template.id!.toString(),
        });

      await DiscoveryImportRunner.runProjectImports(projectId);

      const firstResults: Array<DiscoveryImportHostResult> =
        await resultsOf(first);

      expect(
        firstResults.every((result: DiscoveryImportHostResult): boolean => {
          return result.device === DiscoveryImportDeviceOutcome.AlreadyAdded;
        }),
      ).toBe(true);
      expect(outcomeOf(firstResults, plain)).toBe(
        DiscoveryImportMonitorOutcome.Created,
      );
      expect(outcomeOf(firstResults, handMade)).toBe(
        DiscoveryImportMonitorOutcome.Created,
      );
      // The monitor a person made from the template, read through what watches the device.
      expect(outcomeOf(firstResults, linked)).toBe(
        DiscoveryImportMonitorOutcome.AlreadyThere,
      );
      expect(outcomeOf(firstResults, camera)).toBe(
        DiscoveryImportMonitorOutcome.Skipped,
      );

      for (const device of [plain, handMade]) {
        const made: Array<Monitor> = await monitorsOf(device.id!);

        expect(made).toHaveLength(1);
        expect(made[0]!.monitorTemplateId?.toString()).toBe(
          template.id!.toString(),
        );
        expect(made[0]!.createdByUserId?.toString()).toBe(userId.toString());
      }

      expect(await watchingMonitorsOf(linked.id!)).toHaveLength(1);
      expect(await monitorsOf(camera.id!)).toHaveLength(0);

      // Again: nothing is made twice.
      const second: NetworkDeviceDiscoveryImport =
        await DiscoveryImportRunner.startFromDevices({
          projectId: projectId,
          props: personProps,
          deviceIds: selected,
          monitorTemplateId: template.id!.toString(),
        });

      await DiscoveryImportRunner.runProjectImports(projectId);

      const secondResults: Array<DiscoveryImportHostResult> =
        await resultsOf(second);

      for (const device of [plain, handMade, linked]) {
        expect(outcomeOf(secondResults, device)).toBe(
          DiscoveryImportMonitorOutcome.AlreadyThere,
        );
      }

      expect(await monitorsOf(plain.id!)).toHaveLength(1);
      expect(await monitorsOf(handMade.id!)).toHaveLength(1);
    }, 180000);

    /*
     * WHAT A PASS READS OF THE PROJECT'S MONITORS (#12376). A pass that can
     * give its hosts monitors reads the monitors made for the devices at
     * its scan's addresses - by their ids, along the index of the monitors
     * made for a device, without a step - instead of every Network Device
     * monitor of the project, steps and all.
     */
    interface PlanNode {
      "Node Type": string;
      "Relation Name"?: string;
      "Index Name"?: string;
      "Index Cond"?: string;
      "Actual Rows"?: number;
      "Actual Loops"?: number;
      "Rows Removed by Filter"?: number;
      "Rows Removed by Index Recheck"?: number;
      Plans?: Array<PlanNode>;
    }

    /*
     * Every node of how Postgres ran a statement. The tables here are small
     * enough that Postgres would read one whole rather than look anything
     * up; on a table of every project's monitors the index is the cheaper
     * way, so plans are asked for with a whole read of a table ruled out.
     * enable_seqscan, which rules it out, is a setting of the session: it is
     * turned off, planned under and reset on one connection, not on
     * whichever one the pool hands each statement, since the first run's
     * work still in flight may hold another (#13524).
     */
    const ranAs: (
      query: string,
      parameters: Array<unknown>,
    ) => Promise<Array<PlanNode>> = async (
      query: string,
      parameters: Array<unknown>,
    ): Promise<Array<PlanNode>> => {
      const queryRunner: QueryRunner = database.createQueryRunner();
      await queryRunner.connect();

      try {
        await queryRunner.query("SET enable_seqscan = off");

        const result: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
          await queryRunner.query(
            `EXPLAIN (ANALYZE, FORMAT JSON) ${query}`,
            parameters,
          );
        const nodes: Array<PlanNode> = [];
        const visit: (node: PlanNode) => void = (node: PlanNode): void => {
          nodes.push(node);

          for (const child of node.Plans || []) {
            visit(child);
          }
        };

        visit(result[0]!["QUERY PLAN"][0]!.Plan);
        return nodes;
      } finally {
        await queryRunner.query("RESET enable_seqscan");
        await queryRunner.release();
      }
    };

    /*
     * The rows each scan of "Monitor" in a plan read: given, and read past.
     * A Bitmap Index Scan reads none of them, only its index, whose entries
     * are not rows: the index keeps one for every version of a row that
     * vacuum has not yet removed. A monitor's first status, written just
     * after the monitor is made, leaves it two when its page has no room
     * for the new version (the update is not HOT), and the Bitmap Index
     * Scan counts both; the Bitmap Heap Scan above it reads the monitor
     * once, as an Index Scan would (#13523).
     */
    const monitorRowsRead: (nodes: Array<PlanNode>) => number = (
      nodes: Array<PlanNode>,
    ): number => {
      return Math.max(
        0,
        ...nodes
          .filter((node: PlanNode): boolean => {
            return (
              node["Node Type"].endsWith("Scan") &&
              node["Relation Name"] === "Monitor"
            );
          })
          .map((node: PlanNode): number => {
            return (
              ((node["Actual Rows"] || 0) +
                (node["Rows Removed by Filter"] || 0) +
                (node["Rows Removed by Index Recheck"] || 0)) *
              (node["Actual Loops"] || 1)
            );
          }),
      );
    };

    test("a pass reads only the monitors made for its scan's devices, along their index, and none of their steps (#12376)", async () => {
      const OTHER_MONITORS: number = 5000;
      const template: MonitorTemplate = await saveTemplate(
        "Enterprise Switch Monitoring",
      );

      const devices: Array<NetworkDevice> = [];

      for (let index: number = 1; index <= 3; index++) {
        devices.push(
          await saveDevice({
            name: `BRCHLANSWI0${index}`,
            address: `10.20.0.${30 + index}`,
          }),
        );
      }

      const first: NetworkDevice = devices[0]!;
      const second: NetworkDevice = devices[1]!;
      const repointedDevice: NetworkDevice = devices[2]!;

      /*
       * The template's monitor an import made for the third device, which a
       * person has since pointed at another device: the device's monitor
       * from the template all the same, so none is made beside it.
       */
      await insertDeviceMonitor({
        name: "BRCHLANSWI03 - Enterprise Switch Monitoring",
        deviceId: ObjectID.generate(),
        monitorTemplateId: template.id!,
        madeForDeviceId: repointedDevice.id!,
      });

      // The project's other 5,000 Network Device monitors, each made for a device of its own.
      const step: MonitorStep = new MonitorStep();
      step.data!.networkDeviceMonitor = {
        networkDeviceId: "__DEVICE__",
        monitorInterfaces: true,
        collectEndpoints: false,
        oids: [],
      };
      const steps: MonitorSteps = new MonitorSteps();
      steps.data = {
        monitorStepsInstanceArray: [step],
        defaultMonitorStatusId: operationalStatusId,
      };

      await database.query(
        `INSERT INTO "${schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "monitorTemplateId", "autoProvisionedNetworkDeviceId")
         SELECT gen_random_uuid(), 1, $1::uuid, 'OTHERSWI' || g, 'otherswi-' || g || '-' || md5(g::text), $2, $3::uuid,
                replace($4::text, '__DEVICE__', device::text)::jsonb, $5::uuid, device
           FROM (SELECT g, gen_random_uuid() AS device FROM generate_series(1, $6::int) AS g) AS other`,
        [
          projectId.toString(),
          MonitorType.NetworkDevice,
          operationalStatusId.toString(),
          JSON.stringify(steps.toJSON()),
          template.id!.toString(),
          OTHER_MONITORS,
        ],
      );
      await database.query(`ANALYZE "${schema}"."Monitor"`);

      await saveScan(devices.map(hostOf));

      const rule: NetworkDeviceAutoImportRule = await saveRule(template);

      const runNow: () => Promise<AutoImportRuleRunResult> =
        async (): Promise<AutoImportRuleRunResult> => {
          return await NetworkDeviceAutoImportRuleEngineService.applyRuleToCompletedScans(
            {
              ruleId: rule.id!,
              projectId: projectId,
              isDryRun: false,
            },
          );
        };

      const made: AutoImportRuleRunResult = await runNow();

      expect(made).toMatchObject({
        hostsSkippedAlreadyRegistered: 3,
        monitorsCreated: 2,
        monitorsSkippedAlreadyExisting: 1,
        monitorsFailed: 0,
      });

      for (const device of [first, second, repointedDevice]) {
        expect(await monitorsOf(device.id!)).toHaveLength(1);
      }

      // Every statement of the run that settles all three.
      const statements: Array<{ query: string; parameters: Array<unknown> }> =
        [];
      jest
        .spyOn(database.logger, "logQuery")
        .mockImplementation(
          (query: string, parameters?: Array<unknown>): void => {
            statements.push({ query: query, parameters: parameters || [] });
          },
        );

      const again: AutoImportRuleRunResult = await runNow();

      expect(again).toMatchObject({
        monitorsCreated: 0,
        monitorsSkippedAlreadyExisting: 3,
        monitorsFailed: 0,
      });

      /*
       * The reads of "Monitor" - its name, then its alias. The first run's
       * creates still have work of their own in flight (each new monitor's
       * status, probes and the like, read by its id); those name the
       * monitor they are about.
       */
      const readsMonitor: RegExp = /"Monitor" "Monitor"/;
      const namesScanDevices: RegExp =
        /"Monitor"\."autoProvisionedNetworkDeviceId" IN \(/;
      const namesMonitorsOrDevices: RegExp =
        /"Monitor"\."(_id|autoProvisionedNetworkDeviceId|networkDeviceId)" (=|IN)/;
      const namesOneDevice: RegExp =
        /"Monitor"\."(autoProvisionedNetworkDeviceId|networkDeviceId)" = /;

      const monitorReads: Array<{ query: string; parameters: Array<unknown> }> =
        statements.filter((statement: { query: string }): boolean => {
          return readsMonitor.test(statement.query);
        });
      const madeForScanDevices: Array<{
        query: string;
        parameters: Array<unknown>;
      }> = monitorReads.filter((statement: { query: string }): boolean => {
        return namesScanDevices.test(statement.query);
      });

      // One read of the monitors made for the scan's three devices, and no step of any.
      expect(madeForScanDevices).toHaveLength(1);
      expect(madeForScanDevices[0]!.query).toMatch(
        /"autoProvisionedNetworkDeviceId" IN \(\$\d+, \$\d+, \$\d+\)/,
      );
      expect(madeForScanDevices[0]!.query).not.toContain('"monitorSteps"');
      expect(
        [first, second, repointedDevice].every((device: NetworkDevice) => {
          return madeForScanDevices[0]!.parameters.includes(
            device.id!.toString(),
          );
        }),
      ).toBe(true);

      // No read of the project's monitors at large, and none of a device's own.
      expect(
        monitorReads.filter((statement: { query: string }): boolean => {
          return !namesMonitorsOrDevices.test(statement.query);
        }),
      ).toEqual([]);
      expect(
        monitorReads.filter((statement: { query: string }): boolean => {
          return namesOneDevice.test(statement.query);
        }),
      ).toEqual([]);

      // Along the index of the monitors made for a device: it reads theirs, not the project's.
      const plan: Array<PlanNode> = await ranAs(
        madeForScanDevices[0]!.query,
        madeForScanDevices[0]!.parameters,
      );

      // Every index it reads, it reads by the devices' ids: none of the project's other monitors' entries.
      const indexReads: Array<PlanNode> = plan.filter(
        (node: PlanNode): boolean => {
          return Boolean(node["Index Name"]);
        },
      );

      expect(indexReads.length).toBeGreaterThan(0);

      for (const indexRead of indexReads) {
        expect(indexRead["Index Cond"] || "").toContain(
          "autoProvisionedNetworkDeviceId",
        );
      }

      expect(monitorRowsRead(plan)).toBeLessThanOrEqual(3);

      // What every pass used to read: each Network Device monitor of the project, steps and all.
      const everyMonitor: Array<PlanNode> = await ranAs(
        `SELECT "_id", "monitorType", "monitorSteps", "monitorTemplateId", "createdFromMonitorTemplateId", "autoProvisionedNetworkDeviceId"
           FROM "${schema}"."Monitor"
          WHERE "projectId" = $1 AND "monitorType" = $2 AND "deletedAt" IS NULL
          ORDER BY "createdAt" ASC LIMIT 10000 OFFSET 0`,
        [projectId.toString(), MonitorType.NetworkDevice],
      );
      const stepBytes: Array<{ bytes: string }> = await database.query(
        `SELECT sum(pg_column_size("monitorSteps"))::text AS "bytes" FROM "${schema}"."Monitor" WHERE "projectId" = $1`,
        [projectId.toString()],
      );

      expect(monitorRowsRead(everyMonitor)).toBeGreaterThanOrEqual(
        OTHER_MONITORS + 3,
      );

      // eslint-disable-next-line no-console
      console.info(
        `#12376: a pass read ${monitorRowsRead(plan)} monitor rows and no steps; the read it replaced read ${monitorRowsRead(everyMonitor)} rows and ${stepBytes[0]!.bytes} bytes of steps`,
      );
    }, 180000);

    /*
     * A running scan's reports and the auto-import pass's stamp (#12375), on
     * the row: a report written as the ingest endpoint writes it, landing
     * while a pass evaluates the hosts it read, and the stamp's
     * compare-and-set on the version.
     */
    describe("a running scan's progress and the pass's stamp (#12375)", () => {
      const saveRunningScan: (
        hosts: Array<DiscoveredNetworkDevice>,
      ) => Promise<NetworkDeviceDiscoveryScan> = async (
        hosts: Array<DiscoveredNetworkDevice>,
      ): Promise<NetworkDeviceDiscoveryScan> => {
        const scan: NetworkDeviceDiscoveryScan =
          new NetworkDeviceDiscoveryScan();
        scan.projectId = projectId;
        scan.probeId = probeId;
        scan.name = "Branch sweep";
        scan.cidr = "10.20.0.0/24";
        scan.status = "In Progress" as never;
        scan.startedAt = OneUptimeDate.getSomeMinutesAgo(10);
        scan.statusMessage =
          "Scan in progress: 64 of 256 addresses swept so far. These results update as the sweep continues.";
        scan.scannedHostCount = 64;
        scan.respondedHostCount = hosts.length;
        scan.discoveredDevices = hosts;
        scan.snmpVersion = "V2c" as never;
        scan.snmpCommunityString = "public";
        scan.snmpPort = 161;
        return await database.manager.save(scan);
      };

      // An import rule that adds devices and no monitor.
      const saveImportRule: () => Promise<NetworkDeviceAutoImportRule> =
        async (): Promise<NetworkDeviceAutoImportRule> => {
          const rule: NetworkDeviceAutoImportRule =
            new NetworkDeviceAutoImportRule();
          rule.projectId = projectId;
          rule.name = "Branch switches";
          rule.isEnabled = true;
          rule.isExclusion = false;
          rule.ipMatchTarget = "10.20.0.0/24";
          return await database.manager.save(rule);
        };

      /*
       * A report of a running sweep, written as the ingest endpoint writes it
       * (App FeatureSet/Telemetry/API/ProbeIngest/DiscoveryScan.ts): with
       * hosts, it stores them, clears the marker and moves the version on;
       * without, it stores the count and the sentence alone.
       */
      const report: (data: {
        scanId: ObjectID;
        scannedHostCount: number;
        hosts?: Array<DiscoveredNetworkDevice> | undefined;
      }) => Promise<void> = async (data: {
        scanId: ObjectID;
        scannedHostCount: number;
        hosts?: Array<DiscoveredNetworkDevice> | undefined;
      }): Promise<void> => {
        const hasHostReport: boolean = data.hosts !== undefined;

        await NetworkDeviceDiscoveryScanService.updateColumnsByIdWithoutHooks({
          id: data.scanId,
          data: {
            statusMessage: `Scan in progress: ${data.scannedHostCount} of 256 addresses swept so far. These results update as the sweep continues.`,
            scannedHostCount: data.scannedHostCount,
            ...(data.hosts
              ? {
                  discoveredDevices: data.hosts,
                  respondedHostCount: data.hosts.length,
                  autoImportProcessedAt: null,
                }
              : {}),
          } as never,
          expectedData: { status: "In Progress" } as never,
          moveVersionOn: hasHostReport,
        });
      };

      /*
       * Lands `write` while the next pass reads the project's rules: after
       * it has read the scan, before it stamps it.
       */
      const duringNextPass: (write: () => Promise<void>) => void = (
        write: () => Promise<void>,
      ): void => {
        const readRules: (...args: Array<unknown>) => Promise<unknown> = (
          NetworkDeviceAutoImportRuleService.findBy as unknown as (
            ...args: Array<unknown>
          ) => Promise<unknown>
        ).bind(NetworkDeviceAutoImportRuleService);

        jest
          .spyOn(NetworkDeviceAutoImportRuleService, "findBy")
          .mockImplementationOnce((async (
            ...args: Array<unknown>
          ): Promise<unknown> => {
            await write();
            return await readRules(...args);
          }) as never);
      };

      // One tick of the worker over the scan.
      const runPass: (
        scanId: ObjectID,
      ) => Promise<AutoImportRuleRunResult | null> = async (
        scanId: ObjectID,
      ): Promise<AutoImportRuleRunResult | null> => {
        return await NetworkDeviceAutoImportRuleEngineService.processCompletedScan(
          {
            scanId: scanId,
            existingHostnamesByProjectId: new Map(),
          },
        );
      };

      type ScanRow = {
        version: number;
        autoImportProcessedAt: Date | null;
        scannedHostCount: number | null;
        discoveredDevices: Array<DiscoveredNetworkDevice> | null;
      };

      const rowOf: (scanId: ObjectID) => Promise<ScanRow> = async (
        scanId: ObjectID,
      ): Promise<ScanRow> => {
        const rows: Array<ScanRow> = await database.query(
          `SELECT "version", "autoImportProcessedAt", "scannedHostCount", "discoveredDevices" FROM "${schema}"."NetworkDeviceDiscoveryScan" WHERE "_id" = $1`,
          [scanId.toString()],
        );
        return rows[0]!;
      };

      test("a report of progress alone leaves the pass's stamp standing, and new hosts make it miss", async () => {
        jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);

        const devices: Array<NetworkDevice> = [];

        for (let index: number = 1; index <= 3; index++) {
          devices.push(
            await saveDevice({
              name: `BRCHLANSWI1${index}`,
              address: `10.20.0.${40 + index}`,
            }),
          );
        }

        const hosts: Array<DiscoveredNetworkDevice> = devices.map(hostOf);
        const scan: NetworkDeviceDiscoveryScan = await saveRunningScan(
          hosts.slice(0, 2),
        );
        await saveImportRule();

        const firstRead: ScanRow = await rowOf(scan.id!);
        expect(firstRead.autoImportProcessedAt).toBeNull();

        /*
         * A report of progress alone lands while the pass evaluates the
         * hosts it read. It changes none of them, so the pass stamps the
         * scan all the same. Held to the swept-address count, as it was,
         * this stamp missed, and the next tick evaluated the same hosts.
         */
        duringNextPass(() => {
          return report({ scanId: scan.id!, scannedHostCount: 128 });
        });

        expect(await runPass(scan.id!)).toMatchObject({
          hostsSkippedAlreadyRegistered: 2,
        });

        let row: ScanRow = await rowOf(scan.id!);
        expect(row.scannedHostCount).toBe(128);
        expect(row.version).toBe(firstRead.version);
        expect(row.autoImportProcessedAt).not.toBeNull();

        // Nor does one after the pass send the scan back to it.
        await report({ scanId: scan.id!, scannedHostCount: 192 });

        row = await rowOf(scan.id!);
        expect(row.scannedHostCount).toBe(192);
        expect(row.autoImportProcessedAt).not.toBeNull();
        expect(await runPass(scan.id!)).toBeNull();

        // New hosts do, and move the version on.
        await report({ scanId: scan.id!, scannedHostCount: 224, hosts: hosts });

        row = await rowOf(scan.id!);
        expect(row.autoImportProcessedAt).toBeNull();
        expect(row.version).toBe(firstRead.version + 1);
        expect(row.discoveredDevices).toHaveLength(3);

        /*
         * New hosts landing while a pass evaluates the ones before: the
         * stamp misses, and the scan waits for the next pass...
         */
        duringNextPass(() => {
          return report({
            scanId: scan.id!,
            scannedHostCount: 240,
            hosts: [
              ...hosts,
              {
                ipAddress: "10.20.0.50",
                snmpReachable: false,
              } as DiscoveredNetworkDevice,
            ],
          });
        });

        expect(await runPass(scan.id!)).toMatchObject({
          hostsSkippedAlreadyRegistered: 3,
        });

        row = await rowOf(scan.id!);
        expect(row.version).toBe(firstRead.version + 2);
        expect(row.discoveredDevices).toHaveLength(4);
        expect(row.autoImportProcessedAt).toBeNull();

        // ...which takes them, and stamps it.
        expect(await runPass(scan.id!)).not.toBeNull();

        row = await rowOf(scan.id!);
        expect(row.autoImportProcessedAt).not.toBeNull();
        expect(row.version).toBe(firstRead.version + 2);
      }, 180000);
    });
  },
);
