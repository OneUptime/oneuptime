import {
  EXCLUDED_COLUMN_NAMES,
  REPO_ROOT,
  SelectedColumnSite,
  collectSelectedColumnSites,
  loadModel,
} from "./RelationSelectScan";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import ColumnRefusalMessage from "Common/Server/Types/Database/Permissions/ColumnRefusalMessage";
import UserPermissionUtil from "Common/Server/Utils/UserPermission/UserPermission";
import HeldPermissionsUtil, {
  HeldPermissions,
} from "Common/Types/HeldPermissions";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import fs from "fs";
import path from "path";

/*
 * EVERY COLUMN A SELECT NAMES, AND WHICH OF ITS TABLE'S READERS THE SERVER
 * REFUSES IT (SelectedColumnsEveryReaderReads, #11561).
 *
 * The server refuses a whole read that selects one column its reader may
 * not read (SelectPermission): for that reader not one record is read. A
 * select that names a column narrower than its table - a setting only the
 * owners read, a secret only editors read, a value OneUptime keeps to
 * itself - fails so for every reader of the page the column leaves out:
 * the page is blank for them, or says it failed. #11561's was the services
 * a telemetry page names, read with each one's archive switch whoever read
 * them; every reader of a service reads its switch as the models stand,
 * so it waited on one narrower rule.
 *
 * Such a column is read the way the switch is now: asked for only when
 * PermissionGate.canReadColumn says the reader may read it (ArchiveSwitchSelect,
 * BaseModelTable's secondary fields, MonitorSecretKeySelect), decided as the
 * read goes out. A select written out names only what every reader of its
 * table reads.
 *
 * Each column a `select` names at its top level beside its `modelType`
 * (RelationSelectScan.collectSelectedColumnSites: written out, or a
 * constant named or spread in) is weighed as SelectPermission weighs it
 * (HeldPermissionsUtil.canSelectColumn), once for each reader its table
 * lets in: a person signed in with one of the table's read permissions,
 * and, on an operational resource, one with Read All Operational
 * Resources. Each holds what the server gives them besides that one
 * (getReaderHeldPermissions): Public, User and Logged in User whatever
 * their teams say, and - let in by a permission a team of the project
 * holds - what being one of its members gives: Project User, and the rows
 * every project's set starts with (#11615). A column one of them may not
 * read, or that the table does not have, is a finding.
 *
 * A read made by a file that asks the gate about that column by its name
 * (PermissionGate.canReadColumn(new Probe(), "reportedVersion")) is
 * decided there - read only for those who may, or the column left out -
 * and is no finding.
 *
 * WHAT IT DOES NOT SEE. A select built at run time - a function's result,
 * a conditional spread - which is how a column some readers may not read
 * is asked for; a table's columns, a detail's fields and a table's
 * selectMoreFields, which BaseModelTable and ModelDetail leave out for a
 * reader who may not read them; and whether a file that asks the gate
 * about a column asks it before the very read that names it.
 */

// The Dashboard and the shared UI: what a project's people read.
export const SELECTED_COLUMNS_SCAN_DIRECTORIES: Array<string> = [
  path.join(REPO_ROOT, "App"),
  path.join(REPO_ROOT, "Common", "UI"),
];

// What every person signed in holds, whatever their teams say.
export const SIGNED_IN_PERMISSIONS: Array<Permission> = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];

// The project a reader's rows are built in: the rows name no project of their own.
const READER_PROJECT_ID: ObjectID = new ObjectID(
  "6e1d2c3b-4a59-4687-9a1b-2c3d4e5f6a7b",
);

/*
 * WHAT A READER HOLDS, AS THE SERVER BUILDS IT FOR THEIR REQUESTS (#11615).
 *
 * A person's set in a project is what their teams hold there and, whatever
 * those teams say, what every member holds: the rows every project's set
 * starts with (UserPermissionUtil.getDefaultUserTenantAccessPermission -
 * Logged in User, and the SSO marker, Permission.UnAuthorizedSsoUser) and
 * membership itself (UserPermissionUtil.withProjectUserPermission: Project
 * User). AccessTokenService builds every member's set so, the server's
 * checks read it, and the member's browser keeps it as their snapshot
 * (PermissionGate reads it with HeldPermissionsUtil.fromRows, as here).
 *
 * So a reader let in by a permission a team of the project holds
 * (PermissionHelper.isAssignableToTenant) is weighed with those rows
 * beside it, built by the same functions: a column whose list names
 * Project User is read by every member, whatever their role. The guard
 * once weighed a reader without them, and listed 34 reads of the project's
 * settings as refused to its billing roles and Security Admin, which the
 * server answers them (#11615). A reader let in by a permission no team holds -
 * Public, User, Logged in User - is weighed with it alone: they need not
 * be a member at all.
 */
export const getReaderHeldPermissions: (
  reader: Permission,
) => HeldPermissions = (reader: Permission): HeldPermissions => {
  const readerRow: UserPermission = {
    permission: reader,
    labelIds: [],
    isBlockPermission: false,
    _type: "UserPermission",
  };

  if (!PermissionHelper.isAssignableToTenant(reader)) {
    return HeldPermissionsUtil.fromRows({
      rows: [readerRow],
      globalPermissions: SIGNED_IN_PERMISSIONS,
    });
  }

  const defaults: UserTenantAccessPermission =
    UserPermissionUtil.getDefaultUserTenantAccessPermission(READER_PROJECT_ID);

  const member: UserTenantAccessPermission =
    UserPermissionUtil.withProjectUserPermission({
      ...defaults,
      permissions: [...defaults.permissions, readerRow],
    });

  return HeldPermissionsUtil.fromRows({
    rows: member.permissions,
    globalPermissions: SIGNED_IN_PERMISSIONS,
  });
};

export interface SelectedColumnFinding {
  site: SelectedColumnSite;
  // "<file> <Model>.<column>": what the known list names a finding by.
  key: string;
  // The readers of the table refused it: the one permission each holds.
  refusedReaders: Array<Permission>;
  // The table has no such column: everyone is refused it.
  isNotAColumn: boolean;
  // Why, in words.
  message: string;
}

export interface SelectedColumnsScan {
  sites: Array<SelectedColumnSite>;
  // The sites weighed: their model loaded, the column not one the server never checks.
  checkedCount: number;
  findings: Array<SelectedColumnFinding>;
}

/*
 * The two markers no Dashboard reader holds alone (#11653). The SSO marker
 * alone is held by a session that has not signed in with the SSO its
 * project requires: every request in the project refuses it, and the
 * Dashboard sends it to the project's SSO page, so it reads no page of the
 * project - only the project list across projects, which
 * UnAuthorizedSsoUserReadsGuard holds. Every member holds it too, beside
 * Project User, and is weighed as the member they are. Project API Key is
 * held by API keys alone, which read no Dashboard page.
 */
export const NOT_DASHBOARD_READERS: ReadonlyArray<Permission> = [
  Permission.UnAuthorizedSsoUser,
  Permission.ProjectApiKey,
];

/*
 * The readers a table lets in, each by the one permission that lets them
 * in: its read permissions, and its operation's wildcard on an operational
 * resource - but the markers no Dashboard reader holds alone.
 */
export const getTableReaders: (model: BaseModel) => Array<Permission> = (
  model: BaseModel,
): Array<Permission> => {
  const tablePermissions: Array<Permission> = Array.from(
    new Set(model.getReadPermissions() || []),
  ).filter((permission: Permission): boolean => {
    return !NOT_DASHBOARD_READERS.includes(permission);
  });
  const wildcard: Permission | null = HeldPermissionsUtil.getModelWildcard({
    isOperationalResource: model.isOperationalResource,
    operation: "read",
  });

  return wildcard &&
    tablePermissions.length > 0 &&
    !tablePermissions.includes(wildcard)
    ? [...tablePermissions, wildcard]
    : tablePermissions;
};

// The readers of `model`'s table the server refuses `column` to, as SelectPermission decides.
export const getRefusedReaders: (
  model: BaseModel,
  column: string,
) => Array<Permission> = (
  model: BaseModel,
  column: string,
): Array<Permission> => {
  const tablePermissions: Array<Permission> = model.getReadPermissions() || [];
  const readPermissions: Array<Permission> | undefined =
    model.getColumnAccessControlForAllColumns()[column]?.read;

  return getTableReaders(model).filter((reader: Permission): boolean => {
    return !HeldPermissionsUtil.canSelectColumn(
      getReaderHeldPermissions(reader),
      {
        column: column,
        isOperationalResource: model.isOperationalResource,
        tablePermissions: tablePermissions,
        readPermissions: readPermissions,
      },
    );
  });
};

// Where a site is read, and where its column is written when that is elsewhere.
const where: (site: SelectedColumnSite) => string = (
  site: SelectedColumnSite,
): string => {
  const readAt: string = `${site.file}:${site.line}`;

  return site.writtenAt === readAt
    ? readAt
    : `${readAt} (written at ${site.writtenAt})`;
};

export const getFindingKey: (site: SelectedColumnSite) => string = (
  site: SelectedColumnSite,
): string => {
  return `${site.file} ${site.modelName}.${site.column}`;
};

/*
 * A gate asked about a column by its name: `canReadColumn(new Probe(),
 * "reportedVersion")`, or holdsColumnPermission. Its first argument, and
 * the column.
 */
const GATE_CALL: RegExp = new RegExp(
  "\\b(?:canReadColumn|holdsColumnPermission)\\(\\s*([^,]+?),\\s*[\"'`]([A-Za-z_$][\\w$]*)[\"'`]",
  "g",
);
const MODEL_CONSTRUCTED: RegExp = new RegExp("\\bnew\\s+([A-Za-z_$][\\w$]*)");

/*
 * Whether the file that makes a read asks the gate about the column it
 * reads, of that model - by its name, or of a model it does not name - so
 * the read is made, or the column left out, as the reader may read it: a
 * probe's version read only `if (canReadVersions)` (ProbesTooOldWarning).
 */
const isAskedOfTheGate: (
  site: SelectedColumnSite,
  readFile: (file: string) => string,
) => boolean = (
  site: SelectedColumnSite,
  readFile: (file: string) => string,
): boolean => {
  for (const match of readFile(site.file).matchAll(GATE_CALL)) {
    if (match[2] !== site.column) {
      continue;
    }

    const constructed: string | undefined = MODEL_CONSTRUCTED.exec(
      match[1] || "",
    )?.[1];

    if (!constructed || constructed === site.modelName) {
      return true;
    }
  }

  return false;
};

export async function scanSelectedColumns(
  directories: Array<string> = SELECTED_COLUMNS_SCAN_DIRECTORIES,
): Promise<SelectedColumnsScan> {
  const sites: Array<SelectedColumnSite> =
    collectSelectedColumnSites(directories);
  const models: Map<string, BaseModel | null> = new Map();
  const findings: Array<SelectedColumnFinding> = [];
  const texts: Map<string, string> = new Map();
  let checkedCount: number = 0;

  // A file's source, by its path from the packages folder; read once.
  const readFile: (file: string) => string = (file: string): string => {
    if (!texts.has(file)) {
      texts.set(file, fs.readFileSync(path.join(REPO_ROOT, file), "utf8"));
    }

    return texts.get(file) || "";
  };

  for (const site of sites) {
    if (!models.has(site.modelName)) {
      models.set(site.modelName, await loadModel(site.modelName));
    }

    const model: BaseModel | null = models.get(site.modelName) || null;

    // The server never checks these (ColumnPermissions.getExcludedColumnNames).
    if (!model || EXCLUDED_COLUMN_NAMES.includes(site.column)) {
      continue;
    }

    checkedCount++;

    if (!model.getTableColumnMetadata(site.column)) {
      findings.push({
        site: site,
        key: getFindingKey(site),
        refusedReaders: [],
        isNotAColumn: true,
        message:
          `${where(site)} - selects "${site.column}", which is not a column ` +
          `of ${model.singularName}. The server refuses the whole read to ` +
          `everyone: "Invalid select clause. Cannot select on ` +
          `"${site.column}"."`,
      });
      continue;
    }

    const refusedReaders: Array<Permission> = getRefusedReaders(
      model,
      site.column,
    );

    if (refusedReaders.length === 0 || isAskedOfTheGate(site, readFile)) {
      continue;
    }

    findings.push({
      site: site,
      key: getFindingKey(site),
      refusedReaders: refusedReaders,
      isNotAColumn: false,
      message:
        `${where(site)} - selects ${model.singularName}.${site.column}, ` +
        `which a reader of ${model.pluralName} with ${refusedReaders.join(
          ", ",
        )} may not read. The server refuses them the whole read: ` +
        `"${ColumnRefusalMessage.getSelectRefusal({
          column: site.column,
          permissions: model.getColumnAccessControlFor(site.column)?.read || [],
        })}" Ask for it only when PermissionGate.canReadColumn says the ` +
        `reader may read it, as the read goes out (ArchiveSwitchSelect).`,
    });
  }

  return {
    sites: sites,
    checkedCount: checkedCount,
    findings: findings.sort(
      (a: SelectedColumnFinding, b: SelectedColumnFinding): number => {
        return a.message.localeCompare(b.message);
      },
    ),
  };
}
