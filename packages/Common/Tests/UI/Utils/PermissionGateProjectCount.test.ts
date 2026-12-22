import { describe, expect, jest, test } from "@jest/globals";

/*
 * HOW MANY PROJECTS THE SIGNED-IN USER BELONGS TO, AS PERMISSIONGATE SAYS IT.
 *
 * Active Incidents offers All Projects only to someone in more than one
 * project (#12665). It counted the projects by reading the permission
 * snapshot itself, which PermissionGateGuard keeps to PermissionGate, so it
 * asks PermissionGate.countProjectsTheUserBelongsTo now: the projects of
 * the global snapshot, and 0 before the snapshot lands.
 */

type GlobalSnapshot = { projectIds?: Array<string> } | null;

let mockGlobalSnapshot: GlobalSnapshot = null;

jest.mock("../../../UI/Utils/Permission", () => {
  return {
    __esModule: true,
    default: {
      getAllPermissions: (): Array<unknown> => {
        return [];
      },
      getProjectPermissions: (): null => {
        return null;
      },
      getGlobalPermissions: (): GlobalSnapshot => {
        return mockGlobalSnapshot;
      },
    },
  };
});

import PermissionGate from "../../../UI/Utils/PermissionGate";

describe("PermissionGate.countProjectsTheUserBelongsTo", () => {
  test("is 0 before the global snapshot lands", () => {
    mockGlobalSnapshot = null;

    expect(PermissionGate.countProjectsTheUserBelongsTo()).toBe(0);
  });

  test("is 0 for a snapshot that names no projects", () => {
    mockGlobalSnapshot = {};

    expect(PermissionGate.countProjectsTheUserBelongsTo()).toBe(0);
  });

  test("counts each project the snapshot names", () => {
    mockGlobalSnapshot = { projectIds: ["project-a"] };

    expect(PermissionGate.countProjectsTheUserBelongsTo()).toBe(1);

    mockGlobalSnapshot = {
      projectIds: ["project-a", "project-b", "project-c"],
    };

    expect(PermissionGate.countProjectsTheUserBelongsTo()).toBe(3);
  });
});
