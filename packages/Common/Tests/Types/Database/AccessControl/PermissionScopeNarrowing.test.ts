import PermissionScope from "../../../../Types/Database/AccessControl/PermissionScope";
import PermissionScopeNarrowing, {
  NarrowedBy,
} from "../../../../Types/Database/AccessControl/PermissionScopeNarrowing";
import Permission from "../../../../Types/Permission";
import { describe, expect, test } from "@jest/globals";

/*
 * WHICH SCOPES MEAN WHAT THEY SAY FOR A PERMISSION
 * (Types/Database/AccessControl/PermissionScopeNarrowing): the answers an
 * Add Permission dialog offers, All first, then Owned where owners narrow
 * the permission, then Labels where labels do. Whether the lists match the
 * server is PermissionScopeNarrowingGuard's to say; this is what the
 * dashboard reads from them.
 */

// One permission from each list, and one from none.
const BOTH: Permission = Permission.CreateWorkflow;
const LABELS_ONLY: Permission = PermissionScopeNarrowing
  .NARROWED_BY_LABELS[0] as Permission;
const OWNERS_ONLY: Permission = Permission.ReadSecurityCaseNote;
const NEITHER: Permission = Permission.CreateProjectLabel;

describe("PermissionScopeNarrowing", () => {
  test("each list holds permissions, so every kind of answer is offered somewhere", () => {
    expect(
      PermissionScopeNarrowing.NARROWED_BY_LABELS_AND_OWNERS.length,
    ).toBeGreaterThan(0);
    expect(PermissionScopeNarrowing.NARROWED_BY_LABELS.length).toBeGreaterThan(
      0,
    );
    expect(PermissionScopeNarrowing.NARROWED_BY_OWNERS.length).toBeGreaterThan(
      0,
    );
  });

  test("getNarrowedBy names the list a permission is in, and null for none", () => {
    expect(PermissionScopeNarrowing.getNarrowedBy(BOTH)).toBe(
      NarrowedBy.LabelsAndOwners,
    );
    expect(PermissionScopeNarrowing.getNarrowedBy(LABELS_ONLY)).toBe(
      NarrowedBy.Labels,
    );
    expect(PermissionScopeNarrowing.getNarrowedBy(OWNERS_ONLY)).toBe(
      NarrowedBy.Owners,
    );
    expect(PermissionScopeNarrowing.getNarrowedBy(NEITHER)).toBeNull();
  });

  test("what belongs to a data store, a network device or a runbook is narrowed by its owners", () => {
    for (const permission of [
      Permission.EditDataSecurityIssue,
      Permission.DeleteDataStoreAccess,
      Permission.EditDataStoreFinding,
      Permission.CreateIoTDeviceCredential,
      Permission.CreateNetworkDeviceDiagnostic,
      Permission.EditNetworkDeviceLink,
      Permission.DeleteNetworkEndpoint,
      Permission.CreateNetworkSiteLink,
      Permission.ReadRunbookExecution,
    ]) {
      expect(PermissionScopeNarrowing.getNarrowedBy(permission)).toBe(
        NarrowedBy.LabelsAndOwners,
      );
    }

    /*
     * Create and Edit Runbook Execution are about runs, which carry no labels:
     * granted they narrow by owners only, while a block narrows by labels (#18832).
     */
    for (const permission of [
      Permission.CreateRunbookExecution,
      Permission.EditRunbookExecution,
    ]) {
      expect(PermissionScopeNarrowing.getNarrowedBy(permission)).toBe(
        NarrowedBy.Owners,
      );
      expect(PermissionScopeNarrowing.isNarrowedByOwners(permission)).toBe(
        true,
      );
      expect(PermissionScopeNarrowing.isNarrowedByLabels(permission)).toBe(
        false,
      );
      expect(PermissionScopeNarrowing.getScopes(permission)).toEqual([
        PermissionScope.All,
        PermissionScope.Owned,
      ]);

      expect(
        PermissionScopeNarrowing.getNarrowedBy(permission, {
          isBlockPermission: true,
        }),
      ).toBe(NarrowedBy.Labels);
      expect(
        PermissionScopeNarrowing.isNarrowedByOwners(permission, {
          isBlockPermission: true,
        }),
      ).toBe(false);
      expect(
        PermissionScopeNarrowing.isNarrowedByLabels(permission, {
          isBlockPermission: true,
        }),
      ).toBe(true);
      expect(
        PermissionScopeNarrowing.getScopes(permission, {
          isBlockPermission: true,
        }),
      ).toEqual([PermissionScope.All, PermissionScope.Labels]);
    }

    // Whoever may read network sites reads all of them, and what links them.
    for (const permission of [
      Permission.ReadNetworkSite,
      Permission.ReadNetworkSiteLink,
    ]) {
      expect(PermissionScopeNarrowing.getNarrowedBy(permission)).toBe(
        NarrowedBy.Labels,
      );
    }
  });

  test("what belongs to a status page or a service is narrowed by its owners", () => {
    for (const permission of [
      Permission.CreateStatusPageResource,
      Permission.EditStatusPageMonitorRule,
      Permission.DeleteStatusPageMonitorGroupRule,
      Permission.CreateStatusPageAnnouncement,
      Permission.EditStatusPageAnnouncementTemplate,
      Permission.CreateTelemetrySourceMap,
    ]) {
      expect(PermissionScopeNarrowing.getNarrowedBy(permission)).toBe(
        NarrowedBy.LabelsAndOwners,
      );
    }
  });

  test("a permission narrowed by both is narrowed by labels and by owners", () => {
    expect(PermissionScopeNarrowing.isNarrowedByLabels(BOTH)).toBe(true);
    expect(PermissionScopeNarrowing.isNarrowedByOwners(BOTH)).toBe(true);
    expect(PermissionScopeNarrowing.isNarrowedByAnyScope(BOTH)).toBe(true);
  });

  test("a permission narrowed by labels only is not narrowed by owners", () => {
    expect(PermissionScopeNarrowing.isNarrowedByLabels(LABELS_ONLY)).toBe(true);
    expect(PermissionScopeNarrowing.isNarrowedByOwners(LABELS_ONLY)).toBe(
      false,
    );
    expect(PermissionScopeNarrowing.isNarrowedByAnyScope(LABELS_ONLY)).toBe(
      true,
    );
  });

  test("a permission narrowed by owners only is not narrowed by labels", () => {
    expect(PermissionScopeNarrowing.isNarrowedByLabels(OWNERS_ONLY)).toBe(
      false,
    );
    expect(PermissionScopeNarrowing.isNarrowedByOwners(OWNERS_ONLY)).toBe(true);
    expect(PermissionScopeNarrowing.isNarrowedByAnyScope(OWNERS_ONLY)).toBe(
      true,
    );
  });

  test("a permission no scope narrows is narrowed by nothing", () => {
    expect(PermissionScopeNarrowing.isNarrowedByLabels(NEITHER)).toBe(false);
    expect(PermissionScopeNarrowing.isNarrowedByOwners(NEITHER)).toBe(false);
    expect(PermissionScopeNarrowing.isNarrowedByAnyScope(NEITHER)).toBe(false);
  });

  test.each([
    [
      "both",
      BOTH,
      [PermissionScope.All, PermissionScope.Owned, PermissionScope.Labels],
    ],
    ["labels only", LABELS_ONLY, [PermissionScope.All, PermissionScope.Labels]],
    ["owners only", OWNERS_ONLY, [PermissionScope.All, PermissionScope.Owned]],
    ["neither", NEITHER, [PermissionScope.All]],
  ])(
    "getScopes for a permission narrowed by %s offers All first, then only what narrows it",
    (
      _kind: string,
      permission: Permission,
      expected: Array<PermissionScope>,
    ) => {
      expect(PermissionScopeNarrowing.getScopes(permission)).toEqual(expected);
    },
  );

  test("on a block, owners narrow nothing while labels still count", () => {
    expect(
      PermissionScopeNarrowing.getNarrowedBy(BOTH, { isBlockPermission: true }),
    ).toBe(NarrowedBy.Labels);
    expect(
      PermissionScopeNarrowing.getScopes(BOTH, { isBlockPermission: true }),
    ).toEqual([PermissionScope.All, PermissionScope.Labels]);

    expect(
      PermissionScopeNarrowing.getNarrowedBy(LABELS_ONLY, {
        isBlockPermission: true,
      }),
    ).toBe(NarrowedBy.Labels);
    expect(
      PermissionScopeNarrowing.getScopes(LABELS_ONLY, {
        isBlockPermission: true,
      }),
    ).toEqual([PermissionScope.All, PermissionScope.Labels]);

    expect(
      PermissionScopeNarrowing.getNarrowedBy(OWNERS_ONLY, {
        isBlockPermission: true,
      }),
    ).toBeNull();
    expect(
      PermissionScopeNarrowing.isNarrowedByAnyScope(OWNERS_ONLY, {
        isBlockPermission: true,
      }),
    ).toBe(false);
    expect(
      PermissionScopeNarrowing.getScopes(OWNERS_ONLY, {
        isBlockPermission: true,
      }),
    ).toEqual([PermissionScope.All]);

    expect(
      PermissionScopeNarrowing.getNarrowedBy(NEITHER, {
        isBlockPermission: true,
      }),
    ).toBeNull();
    expect(
      PermissionScopeNarrowing.getScopes(NEITHER, { isBlockPermission: true }),
    ).toEqual([PermissionScope.All]);
  });

  test("a role that reaches the whole project by definition is offered All alone", () => {
    for (const permission of [
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
      Permission.SettingsMember,
      Permission.BillingViewer,
    ]) {
      expect(PermissionScopeNarrowing.getScopes(permission)).toEqual([
        PermissionScope.All,
      ]);
    }
  });

  test("a value that is no permission at all is narrowed by nothing", () => {
    expect(
      PermissionScopeNarrowing.getScopes("NotAPermission" as Permission),
    ).toEqual([PermissionScope.All]);
  });

  test("the answers come back as a new list each time, so a caller may change its own", () => {
    const first: Array<PermissionScope> =
      PermissionScopeNarrowing.getScopes(BOTH);
    first.pop();

    expect(PermissionScopeNarrowing.getScopes(BOTH)).toHaveLength(3);
  });
});
