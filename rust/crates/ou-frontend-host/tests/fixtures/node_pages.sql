-- The rows the pages of tests/node_answers_suite.rs are read from, as Node's services write
-- them, on a database holding Node's schema. node_answers.json holds what Node's own code
-- answers of them (CustomDomainResolutionCache.resolve, getStatusPageData,
-- getPublicDashboardData, FormService.getFormNameOnCustomDomain,
-- canServeStatusPageCustomizations, CustomDomainAllowedReader.isAllowed), run on these rows.

INSERT INTO "Project" ("_id", "version", "name", "slug", "isBlocked") VALUES
  ('a0000000-0000-4000-8000-000000000001', 1, 'Acme', 'acme-node-pages', false),
  ('a0000000-0000-4000-8000-000000000002', 1, 'Blocked', 'blocked-node-pages', true);

INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug", "isVerified",
  "domainVerificationText", "deletedAt") VALUES
  ('d0000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001',
   'acme.test', 'acme-test', true, 'oneuptime-verification-acme', NULL),
  ('d0000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001',
   'pending.test', 'pending-test', false, 'oneuptime-verification-pending', NULL),
  ('d0000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001',
   'dropped.test', 'dropped-test', true, 'oneuptime-verification-dropped', now());

INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "pageTitle",
  "pageDescription", "theme", "visualTheme", "defaultLanguage", "enableSearchEngineIndexing",
  "isArchived", "isPublicStatusPage", "ipWhitelist", "requireSsoForLogin",
  "enableMasterPassword", "masterPassword", "headerHTML", "footerHTML", "customJavaScript",
  "deletedAt") VALUES
  -- Anyone may read it.
  ('50000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001', 'Acme', 'acme-status', '  Acme Status  ',
   'Live uptime', 'Dark', 'Compact', 'ar', true, false, true, NULL, false, false, NULL,
   NULL, NULL, NULL, NULL),
  -- Archived.
  ('50000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001', 'Old', 'old-status', 'Old', NULL, 'Light',
   'Modern', 'en', true, true, true, NULL, false, false, NULL, NULL, NULL, NULL, NULL),
  -- Its project blocked.
  ('50000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001', 'Blocked', 'blocked-status', 'Blocked', NULL,
   'Light', 'Modern', 'en', true, false, true, NULL, false, false, NULL, NULL, NULL, NULL,
   NULL),
  -- Locked behind a password, with an allowlist of blanks.
  ('50000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001', 'Locked', 'locked-status', 'Locked', 'Shh',
   'System', 'Bold', 'de', true, false, true, E' \n ', false, true, 'a-password', NULL,
   NULL, NULL, NULL),
  -- Its own HTML.
  ('50000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001', 'Custom', 'custom-status', 'Custom', NULL,
   'Light', 'Minimal', 'fr', true, false, true, NULL, false, false, NULL,
   '<div class="banner  wide"><p class=''wide note''>Hi</p></div>', '', NULL, NULL),
  -- Its own JavaScript, and only signed-in visitors.
  ('50000000-0000-4000-8000-000000000006', 1, 'a0000000-0000-4000-8000-000000000001', 'Scripted', 'scripted-status', 'Scripted',
   NULL, 'Light', 'Modern', 'en', true, false, true, NULL, true, false, NULL, NULL, NULL,
   'go()', NULL),
  -- Untitled, and of settings no release writes.
  ('50000000-0000-4000-8000-000000000007', 1, 'a0000000-0000-4000-8000-000000000001', ' Named ', 'named-status', '   ', NULL,
   'Sepia', 'Retro', 'xx', false, false, false, '192.0.2.1', false, false, NULL, NULL, NULL,
   NULL, NULL),
  -- Deleted.
  ('50000000-0000-4000-8000-000000000008', 1, 'a0000000-0000-4000-8000-000000000001', 'Gone', 'gone-status', 'Gone', NULL, 'Light',
   'Modern', 'en', true, false, true, NULL, false, false, NULL, NULL, NULL, NULL, now()),
  -- No name at all.
  ('50000000-0000-4000-8000-000000000009', 1, 'a0000000-0000-4000-8000-000000000001', '', 'nameless-status', NULL, '', 'Light',
   'Modern', NULL, true, false, true, NULL, false, false, NULL, NULL, NULL, NULL, NULL);

UPDATE "StatusPage" SET "projectId" = 'a0000000-0000-4000-8000-000000000002'
  WHERE "_id" = '50000000-0000-4000-8000-000000000003';

INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId",
  "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "deletedAt") VALUES
  ('5d000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'status', 'status.acme.test', 'token-1', true, NULL),
  ('5d000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'cname', 'cname.acme.test', 'token-2', false, NULL),
  ('5d000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000002', '50000000-0000-4000-8000-000000000001',
   'status', 'status.pending.test', 'token-3', true, NULL),
  ('5d000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000003', '50000000-0000-4000-8000-000000000001',
   'status', 'status.dropped.test', 'token-4', true, NULL),
  ('5d000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000005',
   'custom', 'custom.acme.test', 'token-5', true, NULL),
  ('5d000000-0000-4000-8000-000000000006', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'both', 'both.acme.test', 'token-6', true, NULL),
  ('5d000000-0000-4000-8000-000000000007', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'help_desk', 'help_desk.acme.test', 'token-7', true, NULL),
  ('5d000000-0000-4000-8000-000000000008', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'old', 'old.acme.test', 'token-8', true, now()),
  ('5d000000-0000-4000-8000-000000000009', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', '50000000-0000-4000-8000-000000000001',
   'oneuptime', 'oneuptime.test', 'token-9', true, NULL);

INSERT INTO "Dashboard" ("_id", "version", "projectId", "name", "slug",
  "dashboardViewConfig", "pageTitle", "pageDescription", "description", "theme",
  "isPublicDashboard", "requireSignIn", "enableMasterPassword", "masterPassword",
  "ipWhitelist", "isArchived", "deletedAt") VALUES
  ('b0000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001', 'Metrics', 'metrics',
   '{"_type": "DashboardViewConfig", "components": []}', 'Public Metrics',
   'Latency and errors', 'About', 'Dark', true, false, false, NULL, NULL, false, NULL),
  ('b0000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001', 'Private', 'private',
   '{"_type": "DashboardViewConfig", "components": []}', 'Private', NULL, NULL, 'Light',
   false, false, false, NULL, NULL, false, NULL),
  ('b0000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001', 'Members', 'members',
   '{"_type": "DashboardViewConfig", "components": []}', 'Members', 'For members',
   NULL, 'Dark', true, true, false, NULL, NULL, false, NULL),
  ('b0000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001', 'Locked', 'locked',
   '{"_type": "DashboardViewConfig", "components": []}', NULL, NULL, 'Secret plans',
   'System', true, false, true, 'a-password', NULL, false, NULL),
  ('b0000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001', 'Office', 'office',
   '{"_type": "DashboardViewConfig", "components": []}', 'Office only', 'Inside',
   NULL, 'Dark', true, false, false, NULL, '192.0.2.0/24', false, NULL),
  ('b0000000-0000-4000-8000-000000000006', 1, 'a0000000-0000-4000-8000-000000000001', 'Archived', 'archived',
   '{"_type": "DashboardViewConfig", "components": []}', NULL, NULL, NULL, 'Light', true,
   false, false, NULL, NULL, true, NULL),
  ('b0000000-0000-4000-8000-000000000007', 1, 'a0000000-0000-4000-8000-000000000001', 'Blocked', 'blocked',
   '{"_type": "DashboardViewConfig", "components": []}', NULL, NULL, NULL, 'Light', true,
   false, false, NULL, NULL, false, NULL),
  ('b0000000-0000-4000-8000-000000000008', 1, 'a0000000-0000-4000-8000-000000000001', 'Deleted', 'deleted',
   '{"_type": "DashboardViewConfig", "components": []}', NULL, NULL, NULL, 'Light', true,
   false, false, NULL, NULL, false, now()),
  ('b0000000-0000-4000-8000-000000000009', 1, 'a0000000-0000-4000-8000-000000000001', ' Untitled ', 'untitled',
   '{"_type": "DashboardViewConfig", "components": []}', '', NULL, ' About ', 'Sepia',
   true, false, false, NULL, NULL, false, NULL),
  ('b0000000-0000-4000-8000-00000000000a', 1, 'a0000000-0000-4000-8000-000000000001', '', 'nameless',
   '{"_type": "DashboardViewConfig", "components": []}', NULL, '', '', 'System', true,
   false, false, NULL, '', false, NULL);

UPDATE "Dashboard" SET "projectId" = 'a0000000-0000-4000-8000-000000000002'
  WHERE "_id" = 'b0000000-0000-4000-8000-000000000007';

INSERT INTO "DashboardDomain" ("_id", "version", "projectId", "domainId", "dashboardId",
  "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified", "deletedAt") VALUES
  ('bd000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001',
   'metrics', 'metrics.acme.test', 'token-1', true, NULL),
  ('bd000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000002', 'b0000000-0000-4000-8000-000000000001',
   'metrics', 'metrics.pending.test', 'token-2', false, NULL),
  ('bd000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001',
   'both', 'both.acme.test', 'token-3', true, NULL),
  ('bd000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000008',
   'gone', 'gone.acme.test', 'token-4', true, NULL),
  ('bd000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'b0000000-0000-4000-8000-000000000001',
   'past', 'past.acme.test', 'token-5', true, now());

INSERT INTO "Form" ("_id", "version", "projectId", "name", "isEnabled", "shareKey",
  "ipWhitelist", "deletedAt") VALUES
  ('f0000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001',
   '  Contact us  ', true, 'f5000000-0000-4000-8000-000000000001', NULL, NULL),
  ('f0000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001',
   'Off', false, 'f5000000-0000-4000-8000-000000000002', NULL, NULL),
  ('f0000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001',
   'Office', true, 'f5000000-0000-4000-8000-000000000003', E'10.0.0.0/8\r\n 192.0.2.1 \n\n',
   NULL),
  ('f0000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001',
   '   ', true, 'f5000000-0000-4000-8000-000000000004', NULL, NULL),
  ('f0000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001',
   'Deleted', true, 'f5000000-0000-4000-8000-000000000005', NULL, now());

INSERT INTO "FormDomain" ("_id", "version", "projectId", "domainId", "formId", "subdomain",
  "fullDomain", "cnameVerificationToken", "isCnameVerified", "deletedAt") VALUES
  ('fd000000-0000-4000-8000-000000000001', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000001',
   'contact', 'contact.acme.test', 'token-1', true, NULL),
  ('fd000000-0000-4000-8000-000000000002', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000002', 'f0000000-0000-4000-8000-000000000001',
   'help', 'help.pending.test', 'token-2', true, NULL),
  ('fd000000-0000-4000-8000-000000000003', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000002',
   'off', 'off.acme.test', 'token-3', false, NULL),
  ('fd000000-0000-4000-8000-000000000004', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000003',
   'office', 'office.acme.test', 'token-4', true, NULL),
  ('fd000000-0000-4000-8000-000000000005', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000004',
   'blank', 'blank.acme.test', 'token-5', true, NULL),
  ('fd000000-0000-4000-8000-000000000006', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000001',
   'help_desk', 'help_desk.acme.test', 'token-6', true, NULL),
  ('fd000000-0000-4000-8000-000000000007', 1, 'a0000000-0000-4000-8000-000000000001',
   'd0000000-0000-4000-8000-000000000001', 'f0000000-0000-4000-8000-000000000005',
   'deleted', 'deleted.acme.test', 'token-7', true, NULL);
