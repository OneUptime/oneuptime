-- Permissions that reach further than anybody gave them.
--
-- A permission of a team, an API key or a custom role that is limited to labels goes with the last of
-- them. Some of before still name labels that are all deleted, and were read as given for the whole
-- project: they go now. So does a permission of a custom role that has the scope Labels and no label,
-- which none is saved with: what it was limited to was deleted. The copies that teams and API keys
-- have of a role's permission go with it. One for what its holder owns stays, as labels do not limit
-- it.
--
-- So do the permissions that no team, API key or custom role is given, as OneUptime gives them
-- itself, or as nothing asks for them any more.
DELETE FROM public."CustomRolePermission" p
WHERE p."permission" IN (
        'CurrentUser', 'User', 'Public', 'AuthenticatedRequest',
        'UnAuthorizedSsoUser', 'CustomerSupport',
        'CreateServiceTelemetryService', 'DeleteServiceTelemetryService',
        'EditServiceTelemetryService', 'ReadServiceTelemetryService'
    )
    OR (
        p."scope" IS DISTINCT FROM 'Owned'
        AND EXISTS (SELECT 1 FROM public."CustomRolePermissionLabel" link WHERE link."customRolePermissionId" = p."_id")
        AND NOT EXISTS (
            SELECT 1 FROM public."CustomRolePermissionLabel" link
            JOIN public."Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
            WHERE link."customRolePermissionId" = p."_id"
        )
    )
    OR (
        p."scope" = 'Labels'
        AND NOT EXISTS (
            SELECT 1 FROM public."CustomRolePermissionLabel" link
            WHERE link."customRolePermissionId" = p."_id"
        )
    );

DELETE FROM public."TeamPermission" p
WHERE p."permission" IN (
        'CurrentUser', 'User', 'Public', 'AuthenticatedRequest',
        'UnAuthorizedSsoUser', 'CustomerSupport',
        'CreateServiceTelemetryService', 'DeleteServiceTelemetryService',
        'EditServiceTelemetryService', 'ReadServiceTelemetryService'
    )
    OR (
        p."scope" IS DISTINCT FROM 'Owned'
        AND EXISTS (SELECT 1 FROM public."TeamPermissionLabel" link WHERE link."teamPermissionId" = p."_id")
        AND NOT EXISTS (
            SELECT 1 FROM public."TeamPermissionLabel" link
            JOIN public."Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
            WHERE link."teamPermissionId" = p."_id"
        )
    );

DELETE FROM public."ApiKeyPermission" p
WHERE p."permission" IN (
        'CurrentUser', 'User', 'Public', 'AuthenticatedRequest',
        'UnAuthorizedSsoUser', 'CustomerSupport',
        'CreateServiceTelemetryService', 'DeleteServiceTelemetryService',
        'EditServiceTelemetryService', 'ReadServiceTelemetryService'
    )
    OR (
        EXISTS (SELECT 1 FROM public."ApiKeyPermissionLabel" link WHERE link."apiKeyPermissionId" = p."_id")
        AND NOT EXISTS (
            SELECT 1 FROM public."ApiKeyPermissionLabel" link
            JOIN public."Label" label ON label."_id" = link."labelId" AND label."deletedAt" IS NULL
            WHERE link."apiKeyPermissionId" = p."_id"
        )
    );

-- How many permissions each role has now.
UPDATE public."CustomRole" custom_role
SET "permissionCount" = counted."permissions"
FROM (
    SELECT r."_id", COUNT(p."_id")::int AS "permissions"
    FROM public."CustomRole" r
    LEFT JOIN public."CustomRolePermission" p
        ON p."customRoleId" = r."_id" AND p."projectId" = r."projectId" AND p."deletedAt" IS NULL
    GROUP BY r."_id"
) counted
WHERE counted."_id" = custom_role."_id"
    AND custom_role."permissionCount" IS DISTINCT FROM counted."permissions";
