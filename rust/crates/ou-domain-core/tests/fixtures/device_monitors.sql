-- A project with two branches whose routers have the same address, and the monitors that watch its
-- devices or check their addresses. Asked by `device_monitors_pg.rs`.
--
-- id(kind, number) is the id of a record. checks(..) are the steps of a monitor that check these
-- destinations, watches(..) those of one that watches these devices.
CREATE FUNCTION id(kind text, number int) RETURNS uuid LANGUAGE sql IMMUTABLE AS
$$ SELECT (kind || '000000-0000-4000-8000-' || lpad(number::text, 12, '0'))::uuid $$;
CREATE FUNCTION steps(fields jsonb[]) RETURNS jsonb LANGUAGE sql STABLE AS
$$ SELECT jsonb_build_object('_type', 'MonitorSteps', 'value', jsonb_build_object(
     'monitorStepsInstanceArray',
     jsonb_agg(jsonb_build_object('_type', 'MonitorStep', 'value', field))))
   FROM unnest(fields) AS field $$;
CREATE FUNCTION checks(kind text, VARIADIC destinations text[]) RETURNS jsonb LANGUAGE sql STABLE AS
$$ SELECT steps(array_agg(jsonb_build_object('monitorDestination',
     jsonb_build_object('_type', kind, 'value', destination))))
   FROM unnest(destinations) AS destination $$;
CREATE FUNCTION watches(VARIADIC devices uuid[]) RETURNS jsonb LANGUAGE sql STABLE AS
$$ SELECT steps(array_agg(jsonb_build_object('networkDeviceMonitor',
     jsonb_build_object('networkDeviceId', device))))
   FROM unnest(devices) AS device $$;

INSERT INTO "Project" ("_id", version, name, slug) VALUES
  (id('10', 1), 1, 'Example', 'example'),
  (id('10', 2), 1, 'Another', 'another');
INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority,
  "isOperationalState") VALUES
  (id('20', 1), 1, id('10', 1), 'Operational', 'operational', '#2ab57d', 1, true);
INSERT INTO "Label" ("_id", version, "projectId", name, slug, color) VALUES
  (id('21', 1), 1, id('10', 1), 'Vault', 'vault', '#000000');
INSERT INTO "NetworkAlertPolicy" ("_id", version, "projectId", name) VALUES
  (id('22', 1), 1, id('10', 1), 'Routers');

-- One in each branch, one that polls a switch in both, and one that polls nothing yet.
INSERT INTO "Probe" ("_id", version, "projectId", name, slug, "key", "probeVersion") VALUES
  (id('30', 1), 1, id('10', 1), 'North', 'probe-1', 'made-up-key-1', '1.0.0'),
  (id('30', 2), 1, id('10', 1), 'South', 'probe-2', 'made-up-key-2', '1.0.0'),
  (id('30', 3), 1, id('10', 1), 'Between', 'probe-3', 'made-up-key-3', '1.0.0'),
  (id('30', 4), 1, id('10', 1), 'New', 'probe-4', 'made-up-key-4', '1.0.0');
INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug, "probeId") VALUES
  (id('40', 1), 1, id('10', 1), 'North', 'north', id('30', 1)),
  (id('40', 2), 1, id('10', 1), 'South', 'south', id('30', 2));

INSERT INTO "NetworkDevice" ("_id", version, "projectId", name, slug, hostname, "siteId", "probeId")
VALUES
  (id('50', 1), 1, id('10', 1), 'North router', 'device-1', '10.0.0.5', id('40', 1), id('30', 1)),
  (id('50', 2), 1, id('10', 1), 'South router', 'device-2', '10.0.0.5', id('40', 2), id('30', 2)),
  (id('50', 3), 1, id('10', 1), 'Vault router', 'device-3', '10.0.0.5', id('40', 2), NULL),
  (id('50', 4), 1, id('10', 1), 'North switch', 'device-4', '10.0.0.20', id('40', 1), id('30', 3)),
  (id('50', 5), 1, id('10', 1), 'South switch', 'device-5', '10.0.0.21', id('40', 2), id('30', 3)),
  (id('50', 6), 1, id('10', 1), 'Lobby camera', 'device-6', '2001:DB8::7', NULL, NULL),
  (id('50', 7), 1, id('10', 1), 'North server', 'device-7', '10.0.0.9', id('40', 1), id('30', 1)),
  (id('50', 8), 1, id('10', 2), 'Another router', 'device-8', '10.0.0.5', NULL, NULL),
  (id('50', 9), 1, id('10', 1), 'Busy server', 'device-9', '10.0.0.30', NULL, NULL),
  (id('50', 10), 1, id('10', 1), 'No address', 'device-10', '', NULL, NULL);
INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES (id('50', 3), id('21', 1));

INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType",
  "currentMonitorStatusId", "monitorSteps")
SELECT id('60', monitor.number), 1, id('10', monitor.project), monitor.name,
  'monitor-' || monitor.number, monitor.kind, id('20', 1), monitor.does
FROM (VALUES
  (1, 1, 'By hand', 'Network Device', watches(id('50', 1))),
  (2, 1, 'By a policy', 'Network Device', watches(id('50', 1))),
  (3, 1, 'Of both routers', 'Network Device', watches(id('50', 1), id('50', 2))),
  (4, 1, 'Of the south router', 'Network Device', watches(id('50', 2))),
  (5, 1, 'Deleted watch', 'Network Device', watches(id('50', 1))),

  (11, 1, 'By north', 'Ping', checks('Hostname', '10.0.0.5')),
  (12, 1, 'By both', 'Port', checks('Hostname', '10.0.0.5')),
  (13, 1, 'By none', 'NTP', checks('Hostname', '10.0.0.5')),
  (14, 1, 'By neighbours', 'IP', checks('IP', '10.0.0.5')),
  (15, 1, 'By a new probe', 'Ping', checks('Hostname', '10.0.0.9')),

  (21, 1, 'API', 'API', checks('URL', 'https://[2001:db8::7]:8443/health')),
  (22, 1, 'IP', 'IP', checks('IP', '2001:db8::7')),
  (23, 1, 'NTP', 'NTP', checks('Hostname', '[2001:db8::7]')),
  (24, 1, 'Ping', 'Ping', checks('Hostname', '2001:Db8::7', '2001:db8::7')),
  (25, 1, 'Port', 'Port', checks('Hostname', '2001:db8::7')),
  (26, 1, 'SSL Certificate', 'SSL Certificate', checks('URL', 'https://[2001:db8::7]')),
  (27, 1, 'Vault', 'Ping', checks('Hostname', '2001:db8::7')),
  (28, 1, 'Website', 'Website', checks('URL', 'https://[2001:db8::7]/')),

  -- Not on the camera's address, or not without a device.
  (31, 1, 'Another address', 'Ping', checks('Hostname', '2001:db8::70')),
  (32, 1, 'Another host', 'Website', checks('URL', 'https://example.com/2001:db8::7')),
  (33, 1, 'Two hosts', 'Ping', checks('Hostname', '2001:db8::7', '2001:db8::8')),
  (34, 1, 'Tied', 'Ping', checks('Hostname', '2001:db8::7')),
  (35, 1, 'Made for it', 'Ping', checks('Hostname', '2001:db8::7')),
  (36, 1, 'Another kind', 'DNS', checks('Hostname', '2001:db8::7')),
  (37, 1, 'Deleted check', 'Ping', checks('Hostname', '2001:db8::7')),
  (38, 2, 'Of another project', 'Ping', checks('Hostname', '2001:db8::7'))
) AS monitor (number, project, name, kind, does);
UPDATE "Monitor" SET "networkAlertPolicyId" = id('22', 1) WHERE "_id" = id('60', 2);
UPDATE "Monitor" SET "networkDeviceId" = id('50', 1) WHERE "_id" = id('60', 34);
UPDATE "Monitor" SET "autoProvisionedNetworkDeviceId" = id('50', 6) WHERE "_id" = id('60', 35);
UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" IN (id('60', 5), id('60', 37));
INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES
  (id('60', 2), id('21', 1)),
  (id('60', 27), id('21', 1));

-- One more than the page of the busy server is told of.
INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType",
  "currentMonitorStatusId", "monitorSteps")
SELECT id('61', number), 1, id('10', 1), 'Check ' || lpad(number::text, 3, '0'), 'check-' || number,
  'Ping', id('20', 1), checks('Hostname', '10.0.0.30')
FROM generate_series(1, 101) AS number;

INSERT INTO "MonitorProbe" (version, "projectId", "monitorId", "probeId", "isEnabled") VALUES
  -- Switched off, and the monitor's all the same.
  (1, id('10', 1), id('60', 11), id('30', 1), false),
  (1, id('10', 1), id('60', 12), id('30', 1), true),
  (1, id('10', 1), id('60', 12), id('30', 2), true),
  (1, id('10', 1), id('60', 14), id('30', 3), true),
  (1, id('10', 1), id('60', 15), id('30', 4), true),
  (1, id('10', 1), id('60', 24), id('30', 4), true);
