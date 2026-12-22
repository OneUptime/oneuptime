-- The rows the PgAuthResolver tests read, written as Node writes them, on a database with
-- Node's baseline schema. tests/fixtures/node_answers.json holds what Node's own middleware and
-- services answered for these rows (run against a database seeded from this file, the clock at
-- 2026-12-01T00:00:00Z); the Rust tests check PgAuthResolver answers the same.
--
-- {{ENCRYPTION_SECRET}} and {{PREVIOUS_ENCRYPTION_SECRET}} are replaced before the file is run:
-- an API key is stored as the SHA-256 of the secret and the key (HashedApiKey.hash).

-- People. Admin is the newest master admin; Old Admin is one too.
INSERT INTO "User" ("_id", "createdAt", "version", "name", "email", "slug", "isMasterAdmin", "isBlocked") VALUES
  ('a0000000-0000-4000-8000-000000000001', '2026-01-01T00:00:00Z', 1, 'Alice', 'alice@example.com', 'alice', false, false),
  ('a0000000-0000-4000-8000-000000000002', '2026-01-02T00:00:00Z', 1, 'Bob', 'bob@example.com', 'bob', false, true),
  ('a0000000-0000-4000-8000-000000000003', '2026-11-30T00:00:00Z', 1, 'Admin', 'admin@example.com', 'admin', true, false),
  ('a0000000-0000-4000-8000-000000000004', '2026-11-01T00:00:00Z', 1, 'Old Admin', 'old-admin@example.com', 'old-admin', true, false),
  ('a0000000-0000-4000-8000-000000000005', '2026-01-05T00:00:00Z', 1, 'Carol', 'carol@example.com', 'carol', false, false),
  ('a0000000-0000-4000-8000-000000000006', '2026-01-06T00:00:00Z', 1, 'Dave', 'dave@example.com', 'dave', false, false),
  ('a0000000-0000-4000-8000-000000000007', '2026-01-07T00:00:00Z', 1, 'Erin', 'erin@example.com', 'erin', false, false);

-- Projects: on Growth; blocked; asking for SSO (past due, its metered subscription unpaid);
-- with no plan yet; on Free; asking for SSO through one provider; on a plan no
-- SUBSCRIPTION_PLAN_* defines.
INSERT INTO "Project" ("_id", "createdAt", "version", "name", "slug", "isBlocked", "requireSsoForLogin",
    "paymentProviderPlanId", "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus") VALUES
  ('b0000000-0000-4000-8000-000000000001', '2026-02-01T00:00:00Z', 1, 'Acme', 'acme', false, false, 'plan_growth_monthly', 'active', NULL),
  ('b0000000-0000-4000-8000-000000000002', '2026-02-02T00:00:00Z', 1, 'Blocked', 'blocked', true, false, 'plan_scale_monthly', 'active', 'active'),
  ('b0000000-0000-4000-8000-000000000003', '2026-02-03T00:00:00Z', 1, 'SSO', 'sso', false, true, 'plan_scale_yearly', 'past_due', 'unpaid'),
  ('b0000000-0000-4000-8000-000000000004', '2026-02-04T00:00:00Z', 1, 'No Plan', 'no-plan', false, false, NULL, NULL, NULL),
  ('b0000000-0000-4000-8000-000000000005', '2026-02-05T00:00:00Z', 1, 'Free', 'free', false, false, 'plan_free_monthly', 'trialing', NULL),
  ('b0000000-0000-4000-8000-000000000006', '2026-02-06T00:00:00Z', 1, 'Pinned', 'pinned', false, true, 'plan_enterprise_monthly', NULL, NULL),
  ('b0000000-0000-4000-8000-000000000007', '2026-02-07T00:00:00Z', 1, 'Unknown Plan', 'unknown-plan', false, false, 'plan_unknown', 'active', NULL),
  ('b0000000-0000-4000-8000-000000000008', '2026-02-08T00:00:00Z', 1, 'Gone', 'gone', false, false, 'plan_growth_monthly', 'active', NULL);

-- A project deleted since its key was made.
UPDATE "Project" SET "deletedAt" = '2026-11-01T00:00:00Z' WHERE "_id" = 'b0000000-0000-4000-8000-000000000008';

INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "deletedAt") VALUES
  ('c0000000-0000-4000-8000-000000000001', 1, 'b0000000-0000-4000-8000-000000000001', 'Payments', 'payments', '#000000', NULL),
  ('c0000000-0000-4000-8000-000000000002', 1, 'b0000000-0000-4000-8000-000000000001', 'Search', 'search', '#000000', NULL),
  ('c0000000-0000-4000-8000-000000000003', 1, 'b0000000-0000-4000-8000-000000000001', 'Gone', 'gone', '#000000', '2026-06-01T00:00:00Z');

INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES
  ('d0000000-0000-4000-8000-000000000001', 1, 'b0000000-0000-4000-8000-000000000001', 'Engineers', 'engineers'),
  ('d0000000-0000-4000-8000-000000000002', 1, 'b0000000-0000-4000-8000-000000000001', '  Contractors  ', 'contractors'),
  ('d0000000-0000-4000-8000-000000000003', 1, 'b0000000-0000-4000-8000-000000000001', '   ', 'blank'),
  ('d0000000-0000-4000-8000-000000000004', 1, 'b0000000-0000-4000-8000-000000000003', 'SSO Team', 'sso-team'),
  ('d0000000-0000-4000-8000-000000000005', 1, 'b0000000-0000-4000-8000-000000000002', 'Blocked Team', 'blocked-team'),
  ('d0000000-0000-4000-8000-000000000006', 1, 'b0000000-0000-4000-8000-000000000006', 'Pinned Team', 'pinned-team'),
  ('d0000000-0000-4000-8000-000000000007', 1, 'b0000000-0000-4000-8000-000000000001', 'Empty Team', 'empty-team');

-- Memberships: Alice is on three teams of Acme (on one twice), and on a team of each of SSO,
-- Blocked and Pinned; Carol has not accepted; Dave is on a team with no permissions; Bob and
-- Admin are on Engineers; one of Alice's memberships was deleted.
INSERT INTO "TeamMember" ("_id", "createdAt", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "deletedAt") VALUES
  ('e0000000-0000-4000-8000-000000000001', '2026-03-01T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000002', '2026-03-02T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000003', '2026-03-03T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000003', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000004', '2026-03-04T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000005', '2026-03-05T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000003', 'd0000000-0000-4000-8000-000000000004', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000006', '2026-03-06T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000002', 'd0000000-0000-4000-8000-000000000005', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000007', '2026-03-07T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000006', 'd0000000-0000-4000-8000-000000000006', 'a0000000-0000-4000-8000-000000000001', true, NULL),
  ('e0000000-0000-4000-8000-000000000008', '2026-03-08T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000005', false, NULL),
  ('e0000000-0000-4000-8000-000000000009', '2026-03-09T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000007', 'a0000000-0000-4000-8000-000000000006', true, NULL),
  ('e0000000-0000-4000-8000-00000000000a', '2026-03-10T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000002', true, NULL),
  ('e0000000-0000-4000-8000-00000000000b', '2026-03-11T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'a0000000-0000-4000-8000-000000000003', true, NULL),
  ('e0000000-0000-4000-8000-00000000000c', '2026-03-12T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000003', 'd0000000-0000-4000-8000-000000000004', 'a0000000-0000-4000-8000-000000000001', true, '2026-04-01T00:00:00Z');

-- The teams' permissions: Engineers may read incidents of two labels (and one deleted), and
-- create their own; Contractors may not edit incidents, nor delete those of a label (two rows
-- made at once); the blank team may not read monitors; one of Engineers' rows was deleted.
INSERT INTO "TeamPermission" ("_id", "createdAt", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope", "deletedAt") VALUES
  ('f0000000-0000-4000-8000-000000000001', '2026-04-01T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'ReadIncident', false, 'Labels', NULL),
  ('f0000000-0000-4000-8000-000000000002', '2026-04-02T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'CreateIncident', false, 'Owned', NULL),
  ('f0000000-0000-4000-8000-000000000004', '2026-04-03T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', 'DeleteIncident', true, 'All', NULL),
  ('f0000000-0000-4000-8000-000000000003', '2026-04-03T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', 'EditIncident', true, 'All', NULL),
  ('f0000000-0000-4000-8000-000000000005', '2026-04-04T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000003', 'ReadMonitor', true, 'All', NULL),
  ('f0000000-0000-4000-8000-000000000006', '2026-04-05T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000001', 'ProjectAdmin', false, 'All', '2026-05-01T00:00:00Z'),
  ('f0000000-0000-4000-8000-000000000007', '2026-04-06T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000003', 'd0000000-0000-4000-8000-000000000004', 'ProjectAdmin', false, 'All', NULL),
  ('f0000000-0000-4000-8000-000000000008', '2026-04-07T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000002', 'd0000000-0000-4000-8000-000000000005', 'ReadIncident', false, 'All', NULL),
  ('f0000000-0000-4000-8000-000000000009', '2026-04-08T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000006', 'd0000000-0000-4000-8000-000000000006', 'ReadIncident', false, 'All', NULL);

INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES
  ('f0000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000002'),
  ('f0000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000001'),
  ('f0000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000003'),
  ('f0000000-0000-4000-8000-000000000004', 'c0000000-0000-4000-8000-000000000001');

-- API keys, each presented as 5e000000-0000-4000-8000-0000000000NN for key NN: Acme's deploy
-- bot; Acme's key stored as written (before keys were hashed); expired; turned off; the
-- blocked project's; stored under the previous ENCRYPTION_SECRET; the planless project's; the
-- Free project's; the unknown plan's; Acme's key with no name; and a deleted project's.
INSERT INTO "ApiKey" ("_id", "createdAt", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled") VALUES
  ('90000000-0000-4000-8000-000000000001', '2026-05-01T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Deploy bot', 'deploy-bot', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000001', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000002', '2026-05-02T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Written', 'written', '2027-12-01T00:00:00Z', '5e000000-0000-4000-8000-000000000002', true),
  ('90000000-0000-4000-8000-000000000003', '2026-05-03T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Expired', 'expired', '2026-11-30T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000003', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000004', '2026-05-04T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Off', 'off', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000004', 'UTF8')), 'hex'), false),
  ('90000000-0000-4000-8000-000000000005', '2026-05-05T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000002', 'Blocked', 'blocked', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000005', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000006', '2026-05-06T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Rotated', 'rotated', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{PREVIOUS_ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000006', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000007', '2026-05-07T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000004', 'Planless', 'planless', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000007', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000008', '2026-05-08T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000005', 'Free', 'free', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000008', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-000000000009', '2026-05-09T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000007', 'Unknown', 'unknown', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-000000000009', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-00000000000a', '2026-05-10T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', '', 'nameless', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-00000000000a', 'UTF8')), 'hex'), true),
  ('90000000-0000-4000-8000-00000000000b', '2026-05-11T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000008', 'Gone', 'gone', '2027-12-01T00:00:00Z', encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-00000000000b', 'UTF8')), 'hex'), true);

INSERT INTO "ApiKeyPermission" ("_id", "createdAt", "version", "apiKeyId", "projectId", "permission", "isBlockPermission") VALUES
  ('91000000-0000-4000-8000-000000000001', '2026-05-11T00:00:00Z', 1, '90000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001', 'ReadMonitor', false),
  ('91000000-0000-4000-8000-000000000002', '2026-05-12T00:00:00Z', 1, '90000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001', 'EditMonitor', true),
  ('91000000-0000-4000-8000-000000000003', '2026-05-13T00:00:00Z', 1, '90000000-0000-4000-8000-000000000006', 'b0000000-0000-4000-8000-000000000001', 'ReadIncident', false);

INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES
  ('91000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000001'),
  ('91000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000003');

-- A custom role of Acme, Responder: add public notes to incidents of Payments, and read status
-- pages. Contractors and the deploy bot are given it, and each carries a copy of each of its
-- permissions, marked with the role and with what gave it (CustomRoleSync).
INSERT INTO "CustomRole" ("_id", "createdAt", "version", "projectId", "name", "slug", "permissionCount") VALUES
  ('94000000-0000-4000-8000-000000000001', '2026-05-20T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'Responder', 'responder', 2);

INSERT INTO "CustomRolePermission" ("_id", "createdAt", "version", "projectId", "customRoleId", "permission", "scope") VALUES
  ('95000000-0000-4000-8000-000000000001', '2026-05-20T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', '94000000-0000-4000-8000-000000000001', 'CreateIncidentPublicNote', 'Labels'),
  ('95000000-0000-4000-8000-000000000002', '2026-05-20T00:00:01Z', 1, 'b0000000-0000-4000-8000-000000000001', '94000000-0000-4000-8000-000000000001', 'ReadProjectStatusPage', 'All');

INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId") VALUES
  ('95000000-0000-4000-8000-000000000001', 'c0000000-0000-4000-8000-000000000001');

INSERT INTO "TeamCustomRole" ("_id", "createdAt", "version", "projectId", "teamId", "customRoleId") VALUES
  ('96000000-0000-4000-8000-000000000001', '2026-05-21T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', '94000000-0000-4000-8000-000000000001');

INSERT INTO "TeamPermission" ("_id", "createdAt", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope", "customRoleId", "teamCustomRoleId", "customRolePermissionId") VALUES
  ('f0000000-0000-4000-8000-00000000000a', '2026-05-21T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', 'CreateIncidentPublicNote', false, 'Labels', '94000000-0000-4000-8000-000000000001', '96000000-0000-4000-8000-000000000001', '95000000-0000-4000-8000-000000000001'),
  ('f0000000-0000-4000-8000-00000000000b', '2026-05-21T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', 'd0000000-0000-4000-8000-000000000002', 'ReadProjectStatusPage', false, 'All', '94000000-0000-4000-8000-000000000001', '96000000-0000-4000-8000-000000000001', '95000000-0000-4000-8000-000000000002');

INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES
  ('f0000000-0000-4000-8000-00000000000a', 'c0000000-0000-4000-8000-000000000001');

INSERT INTO "ApiKeyCustomRole" ("_id", "createdAt", "version", "projectId", "apiKeyId", "customRoleId") VALUES
  ('97000000-0000-4000-8000-000000000001', '2026-05-22T00:00:00Z', 1, 'b0000000-0000-4000-8000-000000000001', '90000000-0000-4000-8000-000000000001', '94000000-0000-4000-8000-000000000001');

INSERT INTO "ApiKeyPermission" ("_id", "createdAt", "version", "apiKeyId", "projectId", "permission", "isBlockPermission", "customRoleId", "apiKeyCustomRoleId", "customRolePermissionId") VALUES
  ('91000000-0000-4000-8000-000000000004', '2026-05-22T00:00:00Z', 1, '90000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001', 'CreateIncidentPublicNote', false, '94000000-0000-4000-8000-000000000001', '97000000-0000-4000-8000-000000000001', '95000000-0000-4000-8000-000000000001'),
  ('91000000-0000-4000-8000-000000000005', '2026-05-22T00:00:00Z', 1, '90000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001', 'ReadProjectStatusPage', false, '94000000-0000-4000-8000-000000000001', '97000000-0000-4000-8000-000000000001', '95000000-0000-4000-8000-000000000002');

INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId") VALUES
  ('91000000-0000-4000-8000-000000000004', 'c0000000-0000-4000-8000-000000000001');

-- What is still to be hashed again with ENCRYPTION_SECRET.
INSERT INTO "EncryptionSecretPendingRehash" ("_id", "version", "credentialTable", "credentialColumn", "credentialId") VALUES
  ('92000000-0000-4000-8000-000000000001', 1, 'ApiKey', 'apiKey', '90000000-0000-4000-8000-000000000001'),
  ('92000000-0000-4000-8000-000000000006', 1, 'ApiKey', 'apiKey', '90000000-0000-4000-8000-000000000006'),
  ('92000000-0000-4000-8000-0000000000ff', 1, 'GlobalConfig', 'masterApiKey', '00000000-0000-0000-0000-000000000000');

-- The project SSO providers: SSO's, on; SSO's, on, its sign-ins ended an hour ago; SSO's
-- OpenID Connect one, off; Pinned's, the one it names; and another of Pinned's.
INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description", "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled", "signInsEndedAt") VALUES
  ('70000000-0000-4000-8000-000000000001', 1, 'b0000000-0000-4000-8000-000000000003', 'Okta', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, NULL),
  ('70000000-0000-4000-8000-000000000002', 1, 'b0000000-0000-4000-8000-000000000003', 'Ended', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, '2026-11-30T23:00:00Z'),
  ('70000000-0000-4000-8000-000000000004', 1, 'b0000000-0000-4000-8000-000000000006', 'Pinned', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, NULL),
  ('70000000-0000-4000-8000-000000000005', 1, 'b0000000-0000-4000-8000-000000000006', 'Other', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, NULL);

INSERT INTO "ProjectOIDC" ("_id", "version", "projectId", "name", "description", "discoveryURL", "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName", "isEnabled") VALUES
  ('70000000-0000-4000-8000-000000000003', 1, 'b0000000-0000-4000-8000-000000000003', 'OIDC', 'OpenID Connect', 'https://idp.example.com/.well-known/openid-configuration', 'https://idp.example.com', 'oneuptime', 'none', 'openid email', 'email', 'name', false);

UPDATE "Project" SET "requireSsoWithSsoProviderId" = '70000000-0000-4000-8000-000000000004'
  WHERE "_id" = 'b0000000-0000-4000-8000-000000000006';

-- The server's providers: SAML kept to its projects (SSO's, and Acme's turned off); OpenID
-- Connect for every project; SAML turned off; SAML kept to its projects, with none attached;
-- OpenID Connect for every project, its sign-ins ended an hour ago.
INSERT INTO "GlobalSSO" ("_id", "version", "name", "description", "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled", "restrictToAttachedProjects") VALUES
  ('71000000-0000-4000-8000-000000000001', 1, 'Company SAML', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, true),
  ('71000000-0000-4000-8000-000000000002', 1, 'Off SAML', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', false, false),
  ('71000000-0000-4000-8000-000000000003', 1, 'Unattached SAML', 'SAML', 'RSA-SHA256', 'SHA256', 'https://idp.example.com/sso', 'https://idp.example.com', 'certificate', true, true);

INSERT INTO "GlobalOIDC" ("_id", "version", "name", "description", "discoveryURL", "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName", "isEnabled", "restrictToAttachedProjects") VALUES
  ('72000000-0000-4000-8000-000000000001', 1, 'Company OIDC', 'OpenID Connect', 'https://idp.example.com/.well-known/openid-configuration', 'https://idp.example.com', 'oneuptime', 'none', 'openid email', 'email', 'name', true, false);

INSERT INTO "GlobalOIDC" ("_id", "version", "name", "description", "discoveryURL", "issuerURL", "clientId", "clientSecret", "scopes", "emailClaimName", "nameClaimName", "isEnabled", "restrictToAttachedProjects", "signInsEndedAt") VALUES
  ('72000000-0000-4000-8000-000000000002', 1, 'Ended OIDC', 'OpenID Connect', 'https://idp.example.com/.well-known/openid-configuration', 'https://idp.example.com', 'oneuptime', 'none', 'openid email', 'email', 'name', true, false, '2026-11-30T23:00:00Z');

INSERT INTO "GlobalSSOProject" ("_id", "version", "globalSsoId", "projectId", "isEnabled") VALUES
  ('73000000-0000-4000-8000-000000000001', 1, '71000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000003', true),
  ('73000000-0000-4000-8000-000000000002', 1, '71000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001', false);

-- Sessions: Alice's; Alice's, revoked; Bob's; Admin's; Alice's, deleted; Erin's.
INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked", "deletedAt") VALUES
  ('60000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001', 'refresh-1', '2026-12-31T00:00:00Z', false, NULL),
  ('60000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001', 'refresh-2', '2026-12-31T00:00:00Z', true, NULL),
  ('60000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000002', 'refresh-3', '2026-12-31T00:00:00Z', false, NULL),
  ('60000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000003', 'refresh-4', '2026-12-31T00:00:00Z', false, NULL),
  ('60000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001', 'refresh-5', '2026-12-31T00:00:00Z', false, '2026-11-01T00:00:00Z'),
  ('60000000-0000-4000-8000-000000000006', 1, 'a0000000-0000-4000-8000-000000000007', 'refresh-6', '2026-12-31T00:00:00Z', false, NULL);

-- The master API key (5e000000-0000-4000-8000-0000000000ff), on, stored as its hash.
UPDATE "GlobalConfig" SET "isMasterApiKeyEnabled" = true,
  "masterApiKey" = encode(sha256(convert_to('{{ENCRYPTION_SECRET}}' || '5e000000-0000-4000-8000-0000000000ff', 'UTF8')), 'hex'),
  "requireSsoForLogin" = false
  WHERE "_id" = '00000000-0000-0000-0000-000000000000';
