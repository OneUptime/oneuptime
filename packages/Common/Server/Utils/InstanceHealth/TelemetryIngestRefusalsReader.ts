import Project from "../../../Models/DatabaseModels/Project";
import ObjectID from "../../../Types/ObjectID";
import TelemetryIngestRefusalsUtil, {
  TelemetryIngestRefusals,
  TelemetryIngestRefusalsSnapshot,
  TelemetryIngestRefusedProject,
} from "../../../Types/Telemetry/TelemetryIngestRefusals";
import { TELEMETRY_REFUSED_LISTED_PROJECTS } from "../../../Types/InstallationHealth/TelemetryRefusals";
import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import ProjectService from "../../Services/ProjectService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import TelemetryIngestRefusalsFleetInstance, {
  TelemetryIngestRefusalsFleet,
} from "../Telemetry/TelemetryIngestRefusalsFleet";
import {
  readTelemetryIngestSheddingSettingsFromEnv,
  TelemetryIngestSheddingSettings,
} from "../Telemetry/TelemetryIngestShedding";

/*
 * What OneUptime refuses of the telemetry sent to it now, for OneUptime
 * Health (#12764): what every process that takes telemetry wrote that it
 * refuses (TelemetryIngestRefusalsFleet), added up, with each refused
 * project's name from PostgreSQL, and the limits as this process has them.
 * When what the processes wrote cannot be read it says so (isRead: false),
 * never that nothing is refused.
 */

// The most project names read: those Health names, and a few more.
const MAX_PROJECT_NAMES: number = TELEMETRY_REFUSED_LISTED_PROJECTS * 5;

export interface TelemetryIngestRefusalsReaderOptions {
  fleet?: TelemetryIngestRefusalsFleet | undefined;
  readProjectNames?:
    | ((projectIds: Array<string>) => Promise<Map<string, string>>)
    | undefined;
  readSettings?: (() => TelemetryIngestSheddingSettings) | undefined;
}

// Each project's name by its id, for the ids given: as the master admin sees them.
export async function readProjectNames(
  projectIds: Array<string>,
): Promise<Map<string, string>> {
  const names: Map<string, string> = new Map();

  if (projectIds.length === 0 || !PostgresAppInstance.isConnected()) {
    return names;
  }

  const projects: Array<Project> = await ProjectService.findBy({
    query: {
      _id: QueryHelper.any(
        projectIds.map((projectId: string): ObjectID => {
          return new ObjectID(projectId);
        }),
      ),
    },
    select: { _id: true, name: true },
    skip: 0,
    limit: projectIds.length,
    props: { isRoot: true },
  });

  for (const project of projects) {
    const id: string | undefined = project.id?.toString().toLowerCase();
    const name: string | undefined = project.name?.trim();

    if (id && name) {
      names.set(id, name);
    }
  }

  return names;
}

export async function readTelemetryIngestRefusals(
  options: TelemetryIngestRefusalsReaderOptions = {},
): Promise<TelemetryIngestRefusals> {
  const settings: TelemetryIngestSheddingSettings = (
    options.readSettings || readTelemetryIngestSheddingSettingsFromEnv
  )();
  const limits: {
    valkeyMemoryLimitPercent: number;
    projectQueueLimit: number;
  } = {
    valkeyMemoryLimitPercent: settings.valkeyMemoryLimitPercent,
    projectQueueLimit: settings.projectQueueLimit,
  };

  let snapshots: Array<TelemetryIngestRefusalsSnapshot>;

  try {
    snapshots = await (
      options.fleet || TelemetryIngestRefusalsFleetInstance
    ).readSnapshots();
  } catch (err) {
    logger.error(
      "AdminHealth: could not read what the processes that take telemetry refuse, so it is not checked.",
    );
    logger.error(err);
    return TelemetryIngestRefusalsUtil.unread(limits);
  }

  const refusals: TelemetryIngestRefusals = TelemetryIngestRefusalsUtil.merge({
    snapshots: snapshots,
    ...limits,
  });

  const projectIds: Array<string> = [];

  for (const project of refusals.projects) {
    if (
      !projectIds.includes(project.projectId) &&
      projectIds.length < MAX_PROJECT_NAMES
    ) {
      projectIds.push(project.projectId);
    }
  }

  if (projectIds.length === 0) {
    return refusals;
  }

  // A name that cannot be read leaves the project named by its id.
  let names: Map<string, string> = new Map();

  try {
    names = await (options.readProjectNames || readProjectNames)(projectIds);
  } catch (err) {
    logger.error(
      "AdminHealth: could not read the names of the projects whose telemetry is refused; they are named by their ids.",
    );
    logger.error(err);
  }

  return {
    ...refusals,
    projects: refusals.projects.map(
      (
        project: TelemetryIngestRefusedProject,
      ): TelemetryIngestRefusedProject => {
        return {
          ...project,
          projectName: names.get(project.projectId) || null,
        };
      },
    ),
  };
}
