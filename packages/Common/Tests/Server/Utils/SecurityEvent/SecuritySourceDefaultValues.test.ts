import fs from "fs";
import path from "path";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import Project from "../../../../Models/DatabaseModels/Project";
import Reseller from "../../../../Models/DatabaseModels/Reseller";
import SecurityLogSource from "../../../../Models/DatabaseModels/SecurityLogSource";
import SecurityTelemetrySource from "../../../../Models/DatabaseModels/SecurityTelemetrySource";
import EnterpriseEdition from "../../../../Server/Enterprise/EnterpriseEdition";
import ProjectService from "../../../../Server/Services/ProjectService";
import ResellerService from "../../../../Server/Services/ResellerService";
import SecurityLogSourceService from "../../../../Server/Services/SecurityLogSourceService";
import SecurityTelemetrySourceService from "../../../../Server/Services/SecurityTelemetrySourceService";
import SecuritySourceDefaultValues, {
  getDefaultSecurityTelemetrySourceKinds,
} from "../../../../Server/Utils/SecurityEvent/SecuritySourceDefaultValues";
import ObjectID from "../../../../Types/ObjectID";
import { SecurityTelemetrySourceKind } from "../../../../Types/SecurityEvent/SecurityTelemetrySource";
import { getJestSpyOn } from "../../../Spy";

/*
 * Default built-in security sources for a new project (#13136):
 *
 *   - "Your logs" (SecurityLogSource) and the available kinds of "Your
 *     OneUptime data" (SecurityTelemetrySource) start enabled when a project
 *     is created, because they are read-only detectors over telemetry the
 *     project already sends OneUptime.
 *   - Audit log is only seeded on Enterprise Edition (where OneUptime keeps
 *     an audit log).
 *   - Cloud audit logs are seeded on even before a cloud account is
 *     connected: they run only inside connected cloud account reads, with
 *     zero cron overhead until an account exists.
 *   - Existing sources (whether enabled or disabled by an admin) are never
 *     duplicated or overwritten.
 *   - Projects on a reseller plan with telemetry features disabled skip
 *     seeding.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "7ba7b811-9dad-41d1-80b4-00c04fd43301",
);

function buildProject(overrides: Partial<Project> = {}): Project {
  const project: Project = new Project();
  project.id = PROJECT_ID;
  project.name = "Acme";
  Object.assign(project, overrides);
  return project;
}

describe("getDefaultSecurityTelemetrySourceKinds", () => {
  test("Community edition includes traces, network flows, session replays and cloud audit logs, excluding audit log", () => {
    expect(getDefaultSecurityTelemetrySourceKinds(false)).toEqual([
      SecurityTelemetrySourceKind.Traces,
      SecurityTelemetrySourceKind.NetworkFlows,
      SecurityTelemetrySourceKind.RumSessions,
      SecurityTelemetrySourceKind.CloudAudit,
    ]);
  });

  test("Enterprise edition includes all five telemetry source kinds including audit log", () => {
    expect(getDefaultSecurityTelemetrySourceKinds(true)).toEqual([
      SecurityTelemetrySourceKind.Traces,
      SecurityTelemetrySourceKind.NetworkFlows,
      SecurityTelemetrySourceKind.AuditLog,
      SecurityTelemetrySourceKind.RumSessions,
      SecurityTelemetrySourceKind.CloudAudit,
    ]);
  });
});

describe("SecuritySourceDefaultValues", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("seeds Your logs and the four Community telemetry sources enabled on a new project", async () => {
    getJestSpyOn(EnterpriseEdition, "isLoaded").mockReturnValue(false);
    getJestSpyOn(SecurityLogSourceService, "findForProject").mockResolvedValue(
      null as never,
    );
    const createLogSpy: jest.Spied<typeof SecurityLogSourceService.create> =
      jest
        .spyOn(SecurityLogSourceService, "create")
        .mockResolvedValue({} as never);
    getJestSpyOn(SecurityTelemetrySourceService, "findBy").mockResolvedValue(
      [] as never,
    );
    const createTelemetrySpy: jest.Spied<
      typeof SecurityTelemetrySourceService.create
    > = jest
      .spyOn(SecurityTelemetrySourceService, "create")
      .mockResolvedValue({} as never);

    await SecuritySourceDefaultValues.addDefaultSecuritySources(PROJECT_ID);

    expect(createLogSpy).toHaveBeenCalledTimes(1);
    const createdLog: SecurityLogSource = createLogSpy.mock.calls[0]![0]
      .data as SecurityLogSource;
    expect(createdLog.projectId).toBe(PROJECT_ID);
    expect(createdLog.isEnabled).toBe(true);
    expect(createLogSpy.mock.calls[0]![0].props).toEqual({ isRoot: true });

    expect(createTelemetrySpy).toHaveBeenCalledTimes(4);
    const createdKinds: Array<SecurityTelemetrySourceKind | undefined> =
      createTelemetrySpy.mock.calls.map(
        (call: Array<{ data: SecurityTelemetrySource }>) => {
          const item: SecurityTelemetrySource = call[0]!.data;
          expect(item.projectId).toBe(PROJECT_ID);
          expect(item.isEnabled).toBe(true);
          return item.kind;
        },
      );
    expect(createdKinds).toEqual([
      SecurityTelemetrySourceKind.Traces,
      SecurityTelemetrySourceKind.NetworkFlows,
      SecurityTelemetrySourceKind.RumSessions,
      SecurityTelemetrySourceKind.CloudAudit,
    ]);
  });

  test("seeds AuditLog too when Enterprise Edition is loaded", async () => {
    getJestSpyOn(EnterpriseEdition, "isLoaded").mockReturnValue(true);
    getJestSpyOn(SecurityLogSourceService, "findForProject").mockResolvedValue(
      null as never,
    );
    getJestSpyOn(SecurityLogSourceService, "create").mockResolvedValue(
      {} as never,
    );
    getJestSpyOn(SecurityTelemetrySourceService, "findBy").mockResolvedValue(
      [] as never,
    );
    const createTelemetrySpy: jest.Spied<
      typeof SecurityTelemetrySourceService.create
    > = jest
      .spyOn(SecurityTelemetrySourceService, "create")
      .mockResolvedValue({} as never);

    await SecuritySourceDefaultValues.addDefaultSecuritySources(PROJECT_ID);

    expect(createTelemetrySpy).toHaveBeenCalledTimes(5);
    const createdKinds: Array<SecurityTelemetrySourceKind | undefined> =
      createTelemetrySpy.mock.calls.map(
        (call: Array<{ data: SecurityTelemetrySource }>) => {
          return call[0]!.data.kind;
        },
      );
    expect(createdKinds).toContain(SecurityTelemetrySourceKind.AuditLog);
  });

  test("is idempotent and leaves existing disabled or enabled sources untouched", async () => {
    getJestSpyOn(EnterpriseEdition, "isLoaded").mockReturnValue(false);

    const existingLog: SecurityLogSource = new SecurityLogSource();
    existingLog.projectId = PROJECT_ID;
    existingLog.isEnabled = false;
    getJestSpyOn(SecurityLogSourceService, "findForProject").mockResolvedValue(
      existingLog as never,
    );
    const createLogSpy: jest.Spied<typeof SecurityLogSourceService.create> =
      jest
        .spyOn(SecurityLogSourceService, "create")
        .mockResolvedValue({} as never);

    const disabledTraces: SecurityTelemetrySource =
      new SecurityTelemetrySource();
    disabledTraces.kind = SecurityTelemetrySourceKind.Traces;
    disabledTraces.isEnabled = false;

    const enabledFlows: SecurityTelemetrySource = new SecurityTelemetrySource();
    enabledFlows.kind = SecurityTelemetrySourceKind.NetworkFlows;
    enabledFlows.isEnabled = true;

    getJestSpyOn(SecurityTelemetrySourceService, "findBy").mockResolvedValue([
      disabledTraces,
      enabledFlows,
    ] as never);
    const createTelemetrySpy: jest.Spied<
      typeof SecurityTelemetrySourceService.create
    > = jest
      .spyOn(SecurityTelemetrySourceService, "create")
      .mockResolvedValue({} as never);

    await SecuritySourceDefaultValues.addDefaultSecuritySources(PROJECT_ID);

    expect(createLogSpy).not.toHaveBeenCalled();
    expect(createTelemetrySpy).toHaveBeenCalledTimes(2);
    expect(
      createTelemetrySpy.mock.calls.map(
        (call: Array<{ data: SecurityTelemetrySource }>) => {
          return call[0]!.data.kind;
        },
      ),
    ).toEqual([
      SecurityTelemetrySourceKind.RumSessions,
      SecurityTelemetrySourceKind.CloudAudit,
    ]);
  });
});

describe("ProjectService.addDefaultSecuritySources", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("seeds sources for a normal project", async () => {
    const spy: jest.Spied<
      typeof SecuritySourceDefaultValues.addDefaultSecuritySources
    > = jest
      .spyOn(SecuritySourceDefaultValues, "addDefaultSecuritySources")
      .mockResolvedValue(undefined as never);

    const project: Project = buildProject();
    const returned: Project =
      await ProjectService.addDefaultSecuritySources(project);

    expect(returned).toBe(project);
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(PROJECT_ID);
  });

  test("skips seeding when the project's reseller disables telemetry features", async () => {
    const spy: jest.Spied<
      typeof SecuritySourceDefaultValues.addDefaultSecuritySources
    > = jest
      .spyOn(SecuritySourceDefaultValues, "addDefaultSecuritySources")
      .mockResolvedValue(undefined as never);

    const reseller: Reseller = new Reseller();
    reseller.enableTelemetryFeatures = false;
    const project: Project = buildProject({ reseller });

    await ProjectService.addDefaultSecuritySources(project);

    expect(spy).not.toHaveBeenCalled();
  });

  test("skips seeding when resellerId references a reseller without telemetry features", async () => {
    const spy: jest.Spied<
      typeof SecuritySourceDefaultValues.addDefaultSecuritySources
    > = jest
      .spyOn(SecuritySourceDefaultValues, "addDefaultSecuritySources")
      .mockResolvedValue(undefined as never);
    const reseller: Reseller = new Reseller();
    reseller.enableTelemetryFeatures = false;
    const findResellerSpy: jest.Spied<typeof ResellerService.findOneById> = jest
      .spyOn(ResellerService, "findOneById")
      .mockResolvedValue(reseller as never);

    const resellerId: ObjectID = new ObjectID(
      "8ba7b811-9dad-41d1-80b4-00c04fd43302",
    );
    const project: Project = buildProject({ resellerId });

    await ProjectService.addDefaultSecuritySources(project);

    expect(findResellerSpy).toHaveBeenCalledTimes(1);
    expect(spy).not.toHaveBeenCalled();
  });

  test("seeds sources when resellerId references a reseller with telemetry features enabled", async () => {
    const spy: jest.Spied<
      typeof SecuritySourceDefaultValues.addDefaultSecuritySources
    > = jest
      .spyOn(SecuritySourceDefaultValues, "addDefaultSecuritySources")
      .mockResolvedValue(undefined as never);
    const reseller: Reseller = new Reseller();
    reseller.enableTelemetryFeatures = true;
    getJestSpyOn(ResellerService, "findOneById").mockResolvedValue(
      reseller as never,
    );

    const resellerId: ObjectID = new ObjectID(
      "8ba7b811-9dad-41d1-80b4-00c04fd43303",
    );
    const project: Project = buildProject({ resellerId });

    await ProjectService.addDefaultSecuritySources(project);

    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(PROJECT_ID);
  });

  test("ProjectService.onCreateSuccess wires addDefaultSecuritySources alongside security case defaults", () => {
    const source: string = fs.readFileSync(
      path.join(__dirname, "../../../../Server/Services/ProjectService.ts"),
      "utf8",
    );

    expect(source).toContain("this.addDefaultSecuritySources(createdItem),");
  });
});
