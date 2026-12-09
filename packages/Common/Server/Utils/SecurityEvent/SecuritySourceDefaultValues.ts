import EnterpriseEdition from "../../Enterprise/EnterpriseEdition";
import SecurityLogSourceService from "../../Services/SecurityLogSourceService";
import SecurityTelemetrySourceService from "../../Services/SecurityTelemetrySourceService";
import CaptureSpan from "../Telemetry/CaptureSpan";
import SecurityLogSource from "../../../Models/DatabaseModels/SecurityLogSource";
import SecurityTelemetrySource from "../../../Models/DatabaseModels/SecurityTelemetrySource";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import {
  SECURITY_TELEMETRY_SOURCE_KINDS,
  SecurityTelemetrySourceKind,
} from "../../../Types/SecurityEvent/SecurityTelemetrySource";

/*
 * Built-in read-only security sources a new project starts with on
 * (Security Events > Connections):
 *
 *   - "Your logs" (SecurityLogSource): reads the logs the project already
 *     sends OneUptime for sign-ins, sudo, Kubernetes/cloud audit logs,
 *     security products' CEF/LEEF/syslog and web attacks.
 *   - "Your OneUptime data" (SecurityTelemetrySource): traces, network
 *     flows, session replays, cloud audit logs (read alongside connected
 *     cloud accounts with no extra API calls), and - on OneUptime
 *     Enterprise - the audit log.
 *
 * Each reads only data the project already sends OneUptime, with nothing
 * to install and no write side effects. Seeded on project creation
 * (ProjectService.onCreateSuccess) rather than backfilled onto existing
 * projects, so existing admins' choices and Terraform state stay as they
 * are. Idempotent: any source that already exists for the project (whether
 * on or turned off by an admin) is left untouched.
 */
export function getDefaultSecurityTelemetrySourceKinds(
  isEnterpriseEdition: boolean,
): Array<SecurityTelemetrySourceKind> {
  return SECURITY_TELEMETRY_SOURCE_KINDS.filter(
    (kind: SecurityTelemetrySourceKind): boolean => {
      return (
        kind !== SecurityTelemetrySourceKind.AuditLog || isEnterpriseEdition
      );
    },
  );
}

export default class SecuritySourceDefaultValues {
  @CaptureSpan()
  public static async addDefaultSecuritySources(
    projectId: ObjectID,
  ): Promise<void> {
    await Promise.all([
      this.addDefaultLogSource(projectId),
      this.addDefaultTelemetrySources(projectId),
    ]);
  }

  @CaptureSpan()
  public static async addDefaultLogSource(projectId: ObjectID): Promise<void> {
    const existing: SecurityLogSource | null =
      await SecurityLogSourceService.findForProject(projectId);

    if (existing) {
      return;
    }

    const source: SecurityLogSource = new SecurityLogSource();
    source.projectId = projectId;
    source.isEnabled = true;

    await SecurityLogSourceService.create({
      data: source,
      props: {
        isRoot: true,
      },
    });
  }

  @CaptureSpan()
  public static async addDefaultTelemetrySources(
    projectId: ObjectID,
  ): Promise<void> {
    const defaultKinds: Array<SecurityTelemetrySourceKind> =
      getDefaultSecurityTelemetrySourceKinds(EnterpriseEdition.isLoaded());

    const existing: Array<SecurityTelemetrySource> =
      await SecurityTelemetrySourceService.findBy({
        query: {
          projectId: projectId,
        },
        select: {
          kind: true,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    const existingKinds: Set<SecurityTelemetrySourceKind> = new Set(
      existing
        .map((source: SecurityTelemetrySource) => {
          return source.kind;
        })
        .filter(
          (
            kind: SecurityTelemetrySourceKind | undefined,
          ): kind is SecurityTelemetrySourceKind => {
            return Boolean(kind);
          },
        ),
    );

    for (const kind of defaultKinds) {
      if (existingKinds.has(kind)) {
        continue;
      }

      const source: SecurityTelemetrySource = new SecurityTelemetrySource();
      source.projectId = projectId;
      source.kind = kind;
      source.isEnabled = true;

      await SecurityTelemetrySourceService.create({
        data: source,
        props: {
          isRoot: true,
        },
      });
    }
  }
}
