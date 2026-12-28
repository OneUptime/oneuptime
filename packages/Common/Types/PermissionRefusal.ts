import HeldPermissionsUtil, { HeldPermissions } from "./HeldPermissions";
import Permission from "./Permission";
import { PermissionHelper } from "./PermissionHelper";
import { toSentenceTerm } from "./Translator";

/*
 * HOW A REFUSAL SAYS IT: the words the server refuses a caller with - the
 * permission they miss and who can give it, the block that takes one away,
 * the operation nobody may do - naming each permission by its title.
 *
 * Here and not in HeldPermissions, which decides what a caller holds and
 * which every page that reads a model loads (BaseDatabase/ModelPermission):
 * a title is a row of PermissionHelper's table, and esbuild keeps a class
 * whole, so a module that names PermissionHelper carries the whole table -
 * a title, a group and four flags for each of some 1,850 rows. A status
 * page carried it for words only the server writes (#12645). The database
 * models (TablePermission and the scope checks) and the analytics models
 * (AnalyticsDatabase/ModelPermission) refuse in these words.
 */
export default class PermissionRefusalUtil {
  /*
   * Human-readable permission title for refusal messages: never leak raw enum
   * keys like "ReadProjectIncident" to end users. Falls back to the enum value
   * only when PermissionHelper has no title for it.
   */
  public static getPermissionDisplayTitle(permission: Permission): string {
    return PermissionHelper.getPermissionTitles([permission])[0] || permission;
  }

  /*
   * Plain-language block refusal clause naming the permission by its title
   * (never a raw enum identifier) and naming the blocking team when known.
   */
  public static formatBlockRefusalClause(data: {
    permission: Permission;
    teamNames?: ReadonlyArray<string> | undefined;
    teamName?: string | undefined;
  }): string {
    const title: string = PermissionRefusalUtil.getPermissionDisplayTitle(
      data.permission,
    );
    const names: Array<string> = [];

    for (const candidate of [data.teamName, ...(data.teamNames || [])]) {
      const trimmed: string =
        typeof candidate === "string" ? candidate.trim() : "";

      if (trimmed && !names.includes(trimmed)) {
        names.push(trimmed);
      }
    }

    if (names.length === 1) {
      return `${title} is in the "${names[0]}" team's permission block list`;
    }

    if (names.length > 1) {
      return `${title} is in the ${names
        .map((name: string): string => {
          return `"${name}"`;
        })
        .join(", ")} teams' permission block list`;
    }

    return `${title} is in your team's permission block list`;
  }

  /*
   * Same clause when multiple candidate block rows could be responsible.
   */
  public static formatMultipleBlockRefusalClause(data: {
    permissions: ReadonlyArray<Permission>;
    teamNames?: ReadonlyArray<string> | undefined;
  }): string {
    const titles: Array<string> = Array.from(
      new Set<string>(
        data.permissions.map((permission: Permission): string => {
          return PermissionRefusalUtil.getPermissionDisplayTitle(permission);
        }),
      ),
    );
    const subject: string =
      titles.length === 1 ? titles[0]! : `one of ${titles.join(", ")}`;

    const names: Array<string> = Array.from(
      new Set<string>(
        (data.teamNames || [])
          .map((name: string): string => {
            return name.trim();
          })
          .filter(Boolean),
      ),
    );

    if (names.length === 1) {
      return `${subject} is in the "${names[0]}" team's permission block list`;
    }

    if (names.length > 1) {
      return `${subject} is in the ${names
        .map((name: string): string => {
          return `"${name}"`;
        })
        .join(", ")} teams' permission block list`;
    }

    return `${subject} is in your team's permission block list`;
  }

  /*
   * A WRITE NEEDS A READ, on the table: why a caller may change or delete
   * none of a table's records because they may read none of them - one of
   * its read permissions taken away by a block with no labels, or none of
   * them (nor the read wildcard) held - or null when they may read it. The
   * one rule, and the one wording, the database models
   * (TablePermission.checkTableLevelReadForWrite) and the analytics models
   * (AnalyticsDatabase/ModelPermission) refuse a write with - for the
   * analytics models a create of telemetry too, which writes rows only for
   * the resources its caller may read.
   */
  public static getReadForWriteRefusal(
    held: HeldPermissions,
    data: {
      readPermissions: ReadonlyArray<Permission>;
      wildcard: Permission | null | undefined;
      // The record's name, as the refusal names it (the model's singularName).
      recordName: string | null | undefined;
      /*
       * The records, as a sentence that names them all writes them
       * (getRecordsInSentence): "workflows". The record's name otherwise.
       */
      recordsName?: string | undefined;
      // The write: "create", "update", "delete".
      operation: string;
    },
  ): string | null {
    const blockedReadPermission: Permission | undefined =
      data.readPermissions.find((permission: Permission): boolean => {
        return held.blocked.includes(permission);
      });

    if (blockedReadPermission) {
      const clause: string = PermissionRefusalUtil.formatBlockRefusalClause({
        permission: blockedReadPermission,
        teamNames: held.blockedTeamNames?.[blockedReadPermission],
      });

      return `You are not authorized to ${data.operation} ${data.recordName} because you may not read it: ${clause}.`;
    }

    if (
      HeldPermissionsUtil.isGrantedAny(held, data.readPermissions, {
        wildcard: data.wildcard,
      })
    ) {
      return null;
    }

    const titles: Array<string> = PermissionHelper.getPermissionTitles([
      ...data.readPermissions,
    ]);

    if (titles.length === 0) {
      return `${data.recordName || "These"} records cannot be ${PermissionRefusalUtil.getOperationPastParticiple(
        data.operation,
      )} by anyone, because nobody may read them.`;
    }

    return PermissionRefusalUtil.getMissingPermissionRefusal({
      operation: data.operation,
      records: data.recordsName || data.recordName || "these records",
      permissions: data.readPermissions,
      because: `${
        data.operation === "create" ? "creating" : "changing or deleting"
      } a record needs permission to read it too`,
    });
  }

  /*
   * A MISSING PERMISSION, AS A REFUSAL SAYS IT (#11058): what the caller
   * may not do, then who can give them a permission that allows it, and
   * which. It read "You do not have permissions to read Workflow. You need
   * one of these permissions: Project Owner, Project Admin, Read Workflow",
   * with no full stop, "permissions" where one is meant, and nothing about
   * who can give one. The database models (TablePermission), the analytics
   * models (AnalyticsDatabase/ModelPermission) and a write that needs a read
   * (getReadForWriteRefusal) refuse in these words.
   *
   * Who: a Project Owner gives any permission; a Project Admin only those
   * it holds itself, Project Admin among them (the grant ceiling,
   * TeamPermissionService.assertCanGrantPermission). So a list that holds
   * Project Admin - most do - names both, and one that does not names the
   * owner alone. "You", not "your team": an API key's permissions are given
   * on the key, a person's on their team.
   */
  public static getMissingPermissionRefusal(data: {
    // "read", "create", "update", "delete".
    operation: string;
    /*
     * The records, as the middle of a sentence writes them: "workflows",
     * "API keys" (getRecordsInSentence).
     */
    records: string;
    // The permissions any one of which allows it.
    permissions: ReadonlyArray<Permission>;
    // Why these permissions, after a colon: "creating a record needs ...".
    because?: string | undefined;
  }): string {
    const titles: Array<string> = PermissionHelper.getPermissionTitles([
      ...data.permissions,
    ]);

    const who: string = data.permissions.includes(Permission.ProjectAdmin)
      ? "a Project Owner or Project Admin"
      : "a Project Owner";

    const ask: string =
      titles.length === 1
        ? `Ask ${who} to give you this permission: ${titles[0]}.`
        : `Ask ${who} to give you one of these permissions: ${titles.join(", ")}.`;

    return `You do not have permission to ${data.operation} ${data.records}${
      data.because ? `: ${data.because}` : ""
    }. ${ask}`;
  }

  /*
   * A model's records as the middle of a sentence names them, in English:
   * its plural name, lowered where English lowers it ("Workflows" is
   * "workflows", "API Keys" is "API keys", "On-Call Policies" is "on-call
   * policies").
   */
  public static getRecordsInSentence(model: {
    pluralName?: string | null | undefined;
    singularName?: string | null | undefined;
  }): string {
    const name: string = model.pluralName || model.singularName || "";

    return name ? toSentenceTerm(name) : "these records";
  }

  // An operation as a refusal says it was not done: "created", "updated".
  public static getOperationPastParticiple(operation: string): string {
    switch (operation) {
      case "create":
        return "created";
      case "read":
        return "read";
      case "update":
        return "updated";
      case "delete":
        return "deleted";
      default:
        return `${operation}d`;
    }
  }

  /*
   * An operation no permission allows on a table (#7276): its permission
   * list for the operation is empty, so nobody may do it through the
   * Dashboard or the API - OneUptime keeps such records itself (an alert's
   * feed, an invoice). The database models (TablePermission) and the
   * analytics models (AnalyticsDatabase/ModelPermission) refuse it in these
   * words. It read "update on Alert Feed is not allowed.", the operation in
   * lower case first.
   */
  public static getNobodyMayRefusal(data: {
    recordName: string | null | undefined;
    operation: string;
  }): string {
    return `${data.recordName || "These"} records cannot be ${PermissionRefusalUtil.getOperationPastParticiple(
      data.operation,
    )} through the Dashboard or the API: OneUptime keeps them itself.`;
  }
}
