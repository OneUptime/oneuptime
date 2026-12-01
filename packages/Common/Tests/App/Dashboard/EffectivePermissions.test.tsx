import "@testing-library/jest-dom";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import React from "react";
import { MemoryRouter } from "react-router-dom";
import { afterEach, describe, expect, test } from "@jest/globals";
import EffectivePermissionsInspector, {
  EFFECTIVE_PERMISSIONS_TEST_ID,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/EffectivePermissionsInspector";
import {
  EffectivePermissionRowInput,
  EffectivePermissionsSummary,
  EffectiveTeamMembership,
  ResolvedProductAccess,
  resolveEffectivePermissions,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Permission/EffectivePermissionsResolver";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Permission from "../../../Types/Permission";
import ProductKey from "../../../Types/Product/ProductKey";
import { ProductLevel } from "../../../Types/Product/ProductLevels";

const TEAM_PLATFORM_ID: string = "11685000-0000-4000-8000-000000000101";
const TEAM_SECURITY_ID: string = "11685000-0000-4000-8000-000000000102";
const TEAM_PENDING_ID: string = "11685000-0000-4000-8000-000000000103";
const CUSTOM_ROLE_ID: string = "11685000-0000-4000-8000-000000000201";
const LABEL_PROD_ID: string = "11685000-0000-4000-8000-000000000301";

const SAMPLE_MEMBERSHIPS: Array<EffectiveTeamMembership> = [
  {
    teamId: TEAM_PLATFORM_ID,
    teamName: "Platform",
    hasAcceptedInvitation: true,
  },
  {
    teamId: TEAM_SECURITY_ID,
    teamName: "Security Guardrails",
    hasAcceptedInvitation: true,
  },
  {
    teamId: TEAM_PENDING_ID,
    teamName: "Billing Invited",
    hasAcceptedInvitation: false,
  },
];

const SAMPLE_ROWS: Array<EffectivePermissionRowInput> = [
  {
    id: "p1",
    permission: Permission.IncidentMember,
    isBlockPermission: false,
    scope: PermissionScope.Labels,
    labels: [{ id: LABEL_PROD_ID, name: "prod" }],
    teamId: TEAM_PLATFORM_ID,
    teamName: "Platform",
  },
  {
    id: "p2",
    permission: Permission.CloudAdmin,
    isBlockPermission: false,
    scope: PermissionScope.All,
    labels: [],
    teamId: TEAM_PLATFORM_ID,
    teamName: "Platform",
    customRoleId: CUSTOM_ROLE_ID,
    customRoleName: "Cloud Operator",
  },
  {
    id: "p3",
    permission: Permission.ReadProjectProbe,
    isBlockPermission: false,
    scope: PermissionScope.All,
    labels: [],
    teamId: TEAM_PLATFORM_ID,
    teamName: "Platform",
  },
  {
    id: "p4",
    permission: Permission.IncidentMember,
    isBlockPermission: true,
    scope: PermissionScope.All,
    labels: [],
    teamId: TEAM_SECURITY_ID,
    teamName: "Security Guardrails",
  },
  {
    // Belongs to a pending invitation team: must be ignored in effective access.
    id: "p5",
    permission: Permission.BillingAdmin,
    isBlockPermission: false,
    scope: PermissionScope.All,
    labels: [],
    teamId: TEAM_PENDING_ID,
    teamName: "Billing Invited",
  },
];

describe("EffectivePermissionsResolver and EffectivePermissionsInspector", () => {
  afterEach(() => {
    cleanup();
  });

  test("resolves multi-team grants, custom roles, label scopes, pending invitations, and blocking teams", () => {
    const summary: EffectivePermissionsSummary = resolveEffectivePermissions({
      memberships: SAMPLE_MEMBERSHIPS,
      permissionRows: SAMPLE_ROWS,
    });

    expect(summary.activeTeams).toHaveLength(2);
    expect(summary.pendingTeams).toHaveLength(1);
    expect(summary.pendingTeams[0]?.teamName).toBe("Billing Invited");
    expect(summary.inheritedCustomRoles).toHaveLength(1);
    expect(summary.inheritedCustomRoles[0]?.customRoleName).toBe(
      "Cloud Operator",
    );

    // Billing from the pending invitation must NOT grant access.
    const billing: ResolvedProductAccess | undefined =
      summary.productAccess.find((item: ResolvedProductAccess): boolean => {
        return item.product.key === "billing";
      });
    expect(billing?.effectiveLevel).toBeNull();

    // Cloud Admin from custom role on Platform is active.
    const cloud: ResolvedProductAccess | undefined = summary.productAccess.find(
      (item: ResolvedProductAccess): boolean => {
        return item.product.key === ProductKey.Cloud;
      },
    );
    expect(cloud?.effectiveLevel).toBe(ProductLevel.Admin);
    expect(cloud?.directGrants[0]?.source.customRoleName).toBe(
      "Cloud Operator",
    );

    // Incident Member on Platform is overridden by project-wide block on Security Guardrails.
    const incidents: ResolvedProductAccess | undefined =
      summary.productAccess.find((item: ResolvedProductAccess): boolean => {
        return item.product.key === ProductKey.Incidents;
      });
    expect(incidents?.effectiveLevel).toBeNull();
    expect(incidents?.hasActiveBlock).toBe(true);
    expect(incidents?.blocks[0]?.teamName).toBe("Security Guardrails");

    expect(summary.activeBlocks).toHaveLength(1);
    expect(summary.activeBlocks[0]?.teamName).toBe("Security Guardrails");
    expect(summary.granularPermissions).toHaveLength(1);
    expect(summary.granularPermissions[0]?.title).toBe("Read Probe");
  });

  test("renders user effective permissions inspector showing teams, custom roles, label scopes, and blocking team names", () => {
    render(
      <MemoryRouter>
        <EffectivePermissionsInspector
          mode="user"
          isLoading={false}
          memberships={SAMPLE_MEMBERSHIPS}
          permissionRows={SAMPLE_ROWS}
        />
      </MemoryRouter>,
    );

    const root: HTMLElement = screen.getByTestId(EFFECTIVE_PERMISSIONS_TEST_ID);

    expect(root).toHaveTextContent("Platform");
    expect(root).toHaveTextContent("Security Guardrails");
    expect(root).toHaveTextContent("Cloud Operator");
    expect(
      screen.getByTestId("effective-permissions-pending-teams"),
    ).toHaveTextContent("Billing Invited");
    expect(
      screen.getByTestId(`effective-block-${Permission.IncidentMember}`),
    ).toHaveTextContent("Security Guardrails");
    expect(
      screen.getByTestId(`effective-product-${ProductKey.Cloud}`),
    ).toHaveTextContent("Admin");
    expect(
      screen.getByTestId(`effective-product-${ProductKey.Incidents}`),
    ).toHaveTextContent("prod");
    expect(
      screen.getByTestId("effective-permissions-granular-list"),
    ).toHaveTextContent("Read Probe");

    // Search filters products cleanly.
    fireEvent.change(screen.getByTestId("effective-permissions-search"), {
      target: { value: "Cloud" },
    });
    expect(
      screen.getByTestId(`effective-product-${ProductKey.Cloud}`),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId(`effective-product-${ProductKey.Incidents}`),
    ).toBeNull();
  });

  test("renders team effective permissions inspector cleanly", () => {
    render(
      <MemoryRouter>
        <EffectivePermissionsInspector
          mode="team"
          isLoading={false}
          permissionRows={[
            {
              id: "t1",
              permission: Permission.ProjectAdmin,
              isBlockPermission: false,
              scope: PermissionScope.All,
              labels: [],
              teamId: TEAM_PLATFORM_ID,
              teamName: "Platform",
            },
          ]}
        />
      </MemoryRouter>,
    );

    expect(
      screen.getByTestId("effective-permissions-whole-project-list"),
    ).toHaveTextContent("Project Admin");
    expect(
      screen.getByTestId(`effective-product-${ProductKey.Cloud}`),
    ).toHaveTextContent("Admin");
    // ProjectAdmin leaves Billing out.
    expect(screen.queryByTestId("effective-product-billing")).toBeNull();
  });
});
