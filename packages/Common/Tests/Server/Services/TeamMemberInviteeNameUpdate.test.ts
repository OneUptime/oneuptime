import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import os from "os";
import path from "path";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import TeamMemberService from "../../../Server/Services/TeamMemberService";
import DatabaseRequestType from "../../../Server/Types/BaseDatabase/DatabaseRequestType";
import ColumnPermissions from "../../../Server/Types/Database/Permissions/ColumnPermission";
import ColumnWriteRefusedException from "../../../Server/Types/Database/Permissions/ColumnWriteRefusedException";
import OwnedScopePermission from "../../../Server/Types/Database/Permissions/OwnedScopePermission";
import UpdateBy from "../../../Server/Types/Database/UpdateBy";
import OpenAPIUtil from "../../../Server/Utils/OpenAPI";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import ColumnLength from "../../../Types/Database/ColumnLength";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, { UserPermission } from "../../../Types/Permission";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { OpenAPIParser } from "../../../../../Scripts/TerraformProvider/Core/OpenAPIParser";
import { providerGoFilePath } from "../../../../../Scripts/TerraformProvider/Core/ProviderShards";
import { ResourceGenerator } from "../../../../../Scripts/TerraformProvider/Core/ResourceGenerator";
import {
  OpenAPISpec,
  TerraformAttribute,
  TerraformResource,
} from "../../../../../Scripts/TerraformProvider/Core/Types";

/*
 * UPDATING TeamMember.inviteeName IN PLACE (#10174).
 *
 * inviteeName is the label the project shows for a pending invitee until they
 * accept. Giving it the same update permissions as create and normalizing it
 * on update (trim, length cap, blank -> null) lets inviters fix a typo in
 * place and lets Terraform update `oneuptime_team_member.invitee_name` without
 * replacing the membership (no RequiresReplace).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "10174000-0000-4000-8000-000000000001",
);
const USER_ID: ObjectID = new ObjectID("10174000-0000-4000-8000-000000000002");

function callerWith(
  tenantPermissions: Array<Permission>,
  globalPermissions: Array<Permission> = [Permission.CurrentUser],
): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    tenantId: PROJECT_ID,
    ...ON_HIGHEST_PLAN,
    userGlobalAccessPermission: {
      _type: "UserGlobalAccessPermission",
      globalPermissions: globalPermissions,
      projectIds: [PROJECT_ID],
    },
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        _type: "UserTenantAccessPermission",
        projectId: PROJECT_ID,
        permissions: tenantPermissions.map(
          (permission: Permission): UserPermission => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            };
          },
        ),
      },
    },
  };
}

async function runOnBeforeUpdate(
  data: Record<string, unknown>,
): Promise<Record<string, unknown>> {
  const updateBy: UpdateBy<TeamMember> = {
    query: { _id: ObjectID.generate() },
    data: data,
    props: { isRoot: true, tenantId: PROJECT_ID },
    skip: 0,
    limit: 1,
  } as unknown as UpdateBy<TeamMember>;

  const result: { updateBy: UpdateBy<TeamMember> } = await (
    TeamMemberService as unknown as {
      onBeforeUpdate: (
        u: UpdateBy<TeamMember>,
      ) => Promise<{ updateBy: UpdateBy<TeamMember> }>;
    }
  ).onBeforeUpdate(updateBy);

  return result.updateBy.data as unknown as Record<string, unknown>;
}

describe("TeamMemberService.onBeforeUpdate normalizes inviteeName (#10174)", () => {
  test("trims surrounding whitespace and caps length to ShortText", async () => {
    const trimmed: Record<string, unknown> = await runOnBeforeUpdate({
      inviteeName: "  Ada Walker  ",
    });

    expect(trimmed["inviteeName"]).toBe("Ada Walker");

    const overlong: string = `  ${"A".repeat(ColumnLength.ShortText + 25)}  `;
    const capped: Record<string, unknown> = await runOnBeforeUpdate({
      inviteeName: overlong,
    });

    expect(capped["inviteeName"]).toBe("A".repeat(ColumnLength.ShortText));
  });

  test("clears inviteeName to null when given a blank string or null", async () => {
    for (const blank of ["", "   ", "\t\n", null]) {
      const updated: Record<string, unknown> = await runOnBeforeUpdate({
        inviteeName: blank,
      });

      expect(updated["inviteeName"]).toBeNull();
    }
  });

  test("does not touch inviteeName on updates that omit it", async () => {
    const updated: Record<string, unknown> = await runOnBeforeUpdate({});

    expect(Object.prototype.hasOwnProperty.call(updated, "inviteeName")).toBe(
      false,
    );
  });
});

describe("TeamMember.inviteeName update permissions (#10174)", () => {
  test.each([
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.InviteProjectTeamMembers,
  ])(
    "allows %s (a role that may invite) to update inviteeName",
    (role: Permission) => {
      const record: TeamMember = new TeamMember();
      record.inviteeName = "Ada Walker";

      expect(() => {
        ColumnPermissions.checkDataColumnPermissions(
          TeamMember,
          record,
          callerWith([role]),
          DatabaseRequestType.Update,
        );
      }).not.toThrow();
    },
  );

  test.each([
    Permission.EditProjectTeam,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadProjectTeam,
  ])("refuses %s from updating inviteeName", (role: Permission) => {
    const record: TeamMember = new TeamMember();
    record.inviteeName = "Ada Walker";

    expect(() => {
      ColumnPermissions.checkDataColumnPermissions(
        TeamMember,
        record,
        callerWith([role]),
        DatabaseRequestType.Update,
      );
    }).toThrow(ColumnWriteRefusedException);
  });

  test("refuses an invitee holding only CurrentUser from changing their own inviteeName", () => {
    const record: TeamMember = new TeamMember();
    record.inviteeName = "Self Renamed";

    expect(() => {
      ColumnPermissions.checkDataColumnPermissions(
        TeamMember,
        record,
        callerWith([], [Permission.CurrentUser]),
        DatabaseRequestType.Update,
      );
    }).toThrow(ColumnWriteRefusedException);
  });

  describe("Owned-scoped InviteProjectTeamMembers", () => {
    const OWNED_TEAM_ID: ObjectID = new ObjectID(
      "10174000-0000-4000-8000-000000000010",
    );
    const OTHER_TEAM_ID: ObjectID = new ObjectID(
      "10174000-0000-4000-8000-000000000020",
    );

    afterEach(() => {
      jest.restoreAllMocks();
    });

    function ownedInviterProps(): DatabaseCommonInteractionProps {
      return {
        userId: USER_ID,
        tenantId: PROJECT_ID,
        ...ON_HIGHEST_PLAN,
        userGlobalAccessPermission: {
          _type: "UserGlobalAccessPermission",
          globalPermissions: [Permission.CurrentUser],
          projectIds: [PROJECT_ID],
        },
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            _type: "UserTenantAccessPermission",
            projectId: PROJECT_ID,
            permissions: [
              {
                _type: "UserPermission",
                permission: Permission.InviteProjectTeamMembers,
                labelIds: [],
                isBlockPermission: false,
                scope: PermissionScope.Owned,
                teamId: OWNED_TEAM_ID,
              },
            ],
          },
        },
      };
    }

    test("allows updating inviteeName on a team owned by the caller", async () => {
      const getOwnedIds: ReturnType<typeof jest.spyOn> = jest
        .spyOn(OwnedScopePermission, "getOwnedIds")
        .mockResolvedValue([OWNED_TEAM_ID]);

      const membership: TeamMember = new TeamMember();
      membership.id = ObjectID.generate();
      membership.teamId = OWNED_TEAM_ID;
      membership.projectId = PROJECT_ID;

      jest
        .spyOn(TeamMemberService as never, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue([membership] as never);

      const updateBy: UpdateBy<TeamMember> = {
        query: { _id: membership.id },
        data: { inviteeName: "  Ada Walker  " },
        props: ownedInviterProps(),
        skip: 0,
        limit: 1,
      } as unknown as UpdateBy<TeamMember>;

      const result: { updateBy: UpdateBy<TeamMember> } = await (
        TeamMemberService as unknown as {
          onBeforeUpdate: (
            u: UpdateBy<TeamMember>,
          ) => Promise<{ updateBy: UpdateBy<TeamMember> }>;
        }
      ).onBeforeUpdate(updateBy);

      expect(
        (result.updateBy.data as unknown as Record<string, unknown>)[
          "inviteeName"
        ],
      ).toBe("Ada Walker");

      // Asked of the team of the membership updated alone (#12191).
      expect(getOwnedIds.mock.calls[0]![3]).toEqual([OWNED_TEAM_ID.toString()]);
    });

    test("refuses updating inviteeName on a team the caller does not own", async () => {
      jest
        .spyOn(OwnedScopePermission, "getOwnedIds")
        .mockResolvedValue([OWNED_TEAM_ID]);

      const otherMembership: TeamMember = new TeamMember();
      otherMembership.id = ObjectID.generate();
      otherMembership.teamId = OTHER_TEAM_ID;
      otherMembership.projectId = PROJECT_ID;

      jest
        .spyOn(TeamMemberService as never, "findRowsAndHoldUpdateToThem")
        .mockResolvedValue([otherMembership] as never);

      const updateBy: UpdateBy<TeamMember> = {
        query: { _id: otherMembership.id },
        data: { inviteeName: "Renamed Across Teams" },
        props: ownedInviterProps(),
        skip: 0,
        limit: 1,
      } as unknown as UpdateBy<TeamMember>;

      await expect(
        (
          TeamMemberService as unknown as {
            onBeforeUpdate: (
              u: UpdateBy<TeamMember>,
            ) => Promise<{ updateBy: UpdateBy<TeamMember> }>;
          }
        ).onBeforeUpdate(updateBy),
      ).rejects.toThrow(NotAuthorizedException);
    });
  });
});

describe("Terraform provider: oneuptime_team_member.invitee_name updates in place (#10174)", () => {
  let spec: JSONObject;
  let teamMemberResource: TerraformResource;

  beforeAll(() => {
    spec = OpenAPIUtil.generateOpenAPISpec();

    const parser: OpenAPIParser = new OpenAPIParser();
    parser.setSpec(spec as never);

    const found: TerraformResource | undefined = parser
      .getResources()
      .find((resource: TerraformResource): boolean => {
        return resource.name === "team_member";
      });

    expect(found).toBeDefined();
    teamMemberResource = found!;
  });

  test("invitee_name is Optional+Computed and has forceNew: false (no RequiresReplace)", () => {
    const attr: TerraformAttribute | undefined =
      teamMemberResource.schema["invitee_name"];

    expect(attr).toBeDefined();
    expect(attr!.required).toBe(false);
    expect(attr!.optional).toBe(true);
    expect(attr!.computed).toBe(true);
    expect(attr!.forceNew).toBe(false);

    expect(teamMemberResource.operationSchemas?.create).toHaveProperty(
      "invitee_name",
    );
    expect(teamMemberResource.operationSchemas?.update).toHaveProperty(
      "invitee_name",
    );
  });

  test("generated Go resource_team_member.go updates invitee_name in place without RequiresReplace", async () => {
    const outDir: string = fs.mkdtempSync(
      path.join(os.tmpdir(), "oneuptime-tf-team-member-"),
    );

    try {
      const generator: ResourceGenerator = new ResourceGenerator(
        {
          providerName: "oneuptime",
          providerVersion: "1.0.0",
          goModuleName: "github.com/oneuptime/terraform-provider-oneuptime",
          outputDir: outDir,
        },
        spec as unknown as OpenAPISpec,
      );

      await generator.generateResources();

      const filePath: string = path.join(
        outDir,
        providerGoFilePath(
          ResourceGenerator.resourceFileName(teamMemberResource),
        ),
      );
      const goSource: string = fs.readFileSync(filePath, "utf8");

      const blockMatch: RegExpMatchArray | null = goSource.match(
        /"invitee_name":\s*schema\.StringAttribute\{[\s\S]*?\n\s*\},/,
      );

      expect(blockMatch).not.toBeNull();
      expect(blockMatch![0]).toContain("Optional: true");
      expect(blockMatch![0]).toContain("Computed: true");
      expect(blockMatch![0]).toContain(
        "stringplanmodifier.UseStateForUnknown()",
      );
      expect(blockMatch![0]).not.toContain("RequiresReplace");
    } finally {
      fs.rmSync(outDir, { recursive: true, force: true });
    }
  });
});
