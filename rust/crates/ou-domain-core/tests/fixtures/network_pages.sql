-- One project's network. Node's answers about it are in network_pages.json, and this server is
-- asked the same (`network_pages_pg.rs`).
--
-- id(kind, number) is the id of a record; ago(minutes) a time before the pages are asked, at noon
-- of 1 December 2026.
CREATE FUNCTION id(kind text, number int) RETURNS uuid LANGUAGE sql IMMUTABLE AS
$$ SELECT (kind || '000000-0000-4000-8000-' || lpad(number::text, 12, '0'))::uuid $$;
CREATE FUNCTION ago(minutes int) RETURNS timestamptz LANGUAGE sql IMMUTABLE AS
$$ SELECT '2026-12-01T12:00:00Z'::timestamptz - make_interval(mins => minutes) $$;

INSERT INTO "Project" ("_id", version, name, slug) VALUES
  (id('10', 1), 1, 'Example', 'example'),
  (id('10', 2), 1, 'Another', 'another');

INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color, priority,
  "isOperationalState", "isOfflineState") VALUES
  (id('20', 1), 1, id('10', 1), 'Operational', 'operational', '#2ab57d', 1, true, false),
  (id('20', 2), 1, id('10', 1), 'Degraded', 'degraded', '#ffbf53', 2, false, false),
  (id('20', 3), 1, id('10', 1), 'Offline', 'offline', '#fd625e', 3, false, true);

-- Four levels: a region, its cities, a building, its floors.
INSERT INTO "NetworkSiteType" ("_id", version, "projectId", name, slug, "isUnitLevel") VALUES
  (id('30', 1), 1, id('10', 1), 'Region', 'region', false),
  (id('30', 2), 1, id('10', 1), 'City', 'city', false),
  (id('30', 3), 1, id('10', 1), 'Building', 'building', false),
  (id('30', 4), 1, id('10', 1), 'Floor', 'floor', true);

INSERT INTO "NetworkSite" ("_id", version, "projectId", name, slug, "networkSiteTypeId", "siteType",
  "parentSiteId", "materializedPath", depth, address, latitude, longitude,
  "currentMonitorStatusId") VALUES
  (id('40', 1), 1, id('10', 1), 'Europe', 'europe', id('30', 1), NULL,
    NULL, '/' || id('40', 1) || '/', 0, NULL, NULL, NULL, id('20', 2)),
  (id('40', 2), 1, id('10', 1), 'Berlin', 'berlin', id('30', 2), NULL,
    id('40', 1), '/' || id('40', 1) || '/' || id('40', 2) || '/', 1,
    '1 Example Street, Berlin', 52.52, 13.405, id('20', 2)),
  (id('40', 3), 1, id('10', 1), 'Munich', 'munich', id('30', 2), NULL,
    id('40', 1), '/' || id('40', 1) || '/' || id('40', 3) || '/', 1, NULL, 48.1374, 11.5755,
    id('20', 1)),
  (id('40', 4), 1, id('10', 1), 'Head office', 'head-office', id('30', 3), NULL,
    id('40', 2), '/' || id('40', 1) || '/' || id('40', 2) || '/' || id('40', 4) || '/', 2,
    NULL, 52.5163, 13.3777, id('20', 3)),
  (id('40', 5), 1, id('10', 1), 'Floor 1', 'floor-1', id('30', 4), NULL, id('40', 4),
    '/' || id('40', 1) || '/' || id('40', 2) || '/' || id('40', 4) || '/' || id('40', 5) || '/',
    3, NULL, NULL, NULL, id('20', 1)),
  (id('40', 6), 1, id('10', 1), 'Floor 2', 'floor-2', id('30', 4), NULL, id('40', 4),
    '/' || id('40', 1) || '/' || id('40', 2) || '/' || id('40', 4) || '/' || id('40', 6) || '/',
    3, NULL, NULL, NULL, id('20', 3)),
  (id('40', 7), 1, id('10', 1), 'Asia', 'asia', id('30', 1), NULL,
    NULL, '/' || id('40', 7) || '/', 0, NULL, NULL, NULL, NULL),
  -- Of before sites had a type of their own, with its longitude where the latitude goes.
  (id('40', 8), 1, id('10', 1), 'Warehouse', 'warehouse', NULL, 'Depot',
    NULL, '/' || id('40', 8) || '/', 0, NULL, 139.7, 35.6, id('20', 1)),
  (id('40', 9), 1, id('10', 2), 'Another office', 'another-office', NULL, NULL,
    NULL, '/' || id('40', 9) || '/', 0, NULL, 1.5, 2.5, NULL);

INSERT INTO "NetworkSiteStatusTimeline" ("_id", version, "projectId", "siteId", "monitorStatusId",
  "startsAt", "endsAt") VALUES
  (id('41', 1), 1, id('10', 1), id('40', 1), id('20', 1), ago(86400), ago(120)),
  (id('41', 2), 1, id('10', 1), id('40', 1), id('20', 2), ago(120), NULL),
  -- Down for seven hours, five of them planned.
  (id('41', 3), 1, id('10', 1), id('40', 2), id('20', 1), ago(86400), ago(14460)),
  (id('41', 4), 1, id('10', 1), id('40', 2), id('20', 3), ago(14460), ago(14040)),
  (id('41', 5), 1, id('10', 1), id('40', 2), id('20', 1), ago(14040), ago(120)),
  (id('41', 6), 1, id('10', 1), id('40', 2), id('20', 2), ago(120), NULL),
  (id('41', 7), 1, id('10', 1), id('40', 3), id('20', 1), ago(86400), ago(180)),
  (id('41', 8), 1, id('10', 1), id('40', 3), id('20', 3), ago(180), ago(137)),
  (id('41', 9), 1, id('10', 1), id('40', 3), id('20', 1), ago(137), NULL),
  (id('41', 10), 1, id('10', 1), id('40', 4), id('20', 1), ago(86400), ago(30)),
  (id('41', 11), 1, id('10', 1), id('40', 4), id('20', 3), ago(30), NULL),
  (id('41', 12), 1, id('10', 1), id('40', 5), id('20', 1), ago(28800), NULL),
  (id('41', 13), 1, id('10', 1), id('40', 6), id('20', 1), ago(28800), ago(4000)),
  (id('41', 14), 1, id('10', 1), id('40', 6), id('20', 3), ago(4000), NULL);

INSERT INTO "ScheduledMaintenanceState" ("_id", version, "projectId", name, slug, color, "order")
  VALUES (id('42', 1), 1, id('10', 1), 'Scheduled', 'scheduled', '#0000ff', 1);
INSERT INTO "ScheduledMaintenance" ("_id", version, "projectId", title, slug,
  "currentScheduledMaintenanceStateId", "startsAt", "endsAt") VALUES
  (id('43', 1), 1, id('10', 1), 'New router', 'new-router', id('42', 1), ago(14400), ago(14100)),
  (id('43', 2), 1, id('10', 1), 'New switches', 'new-switches', id('42', 1), ago(60), ago(-120)),
  (id('43', 3), 1, id('10', 1), 'Long ago', 'long-ago', id('42', 1), ago(86400), ago(86340));
INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId") VALUES
  (id('43', 1), id('40', 2)),
  (id('43', 2), id('40', 4)),
  (id('43', 3), id('40', 1));

INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType",
  "currentMonitorStatusId", "disableActiveMonitoring", "isArchived", "createdAt") VALUES
  (id('60', 1), 1, id('10', 1), 'Lobby camera', 'lobby-camera', 'Ping', id('20', 3), false, false,
    ago(500)),
  (id('60', 2), 1, id('10', 1), 'Meeting room', 'meeting-room', 'Ping', id('20', 2), true, false,
    ago(499)),
  (id('60', 3), 1, id('10', 1), 'Leased line', 'leased-line', 'Ping', id('20', 2), false, false,
    ago(498)),
  (id('60', 4), 1, id('10', 1), 'Old line', 'old-line', 'Ping', id('20', 3), false, true,
    ago(497));

-- At a site themselves: the website of Berlin, and a server that is down in its head office.
INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType",
  "currentMonitorStatusId", "createdAt", "siteId") VALUES
  (id('60', 5), 1, id('10', 1), 'Shop', 'shop', 'Website', id('20', 1), ago(496), id('40', 2)),
  (id('60', 6), 1, id('10', 1), 'Till server', 'till-server', 'Server', id('20', 3), ago(495),
    id('40', 4));

INSERT INTO "Probe" ("_id", version, "projectId", name, slug, key, "probeVersion", "createdAt") VALUES
  (id('61', 1), 1, id('10', 1), 'Berlin probe', 'berlin-probe', 'berlin-probe', '18.8.0', ago(400)),
  (id('61', 2), 1, id('10', 1), 'Munich probe', 'munich-probe', 'munich-probe', '18.8.0', ago(399)),
  (id('61', 3), 1, NULL, 'Shared probe', 'shared-probe', 'shared-probe', '18.8.0', ago(398));

INSERT INTO "MonitorProbe" ("_id", version, "projectId", "monitorId", "probeId", "createdAt",
  "lastMonitoringLog") VALUES
  (id('62', 1), 1, id('10', 1), id('60', 1), id('61', 1), ago(300), '{
    "step-one": {"isOnline": true, "responseTimeInMs": 12.5, "monitoredAt": "2026-12-01T11:50:00.000Z"},
    "step-two": {"isOnline": false, "responseTimeInMs": 48, "monitoredAt": "2026-12-01T11:58:30.400Z"}}'),
  (id('62', 2), 1, id('10', 1), id('60', 1), id('61', 2), ago(299), '{
    "step-one": {"isOnline": true, "responseTimeInMs": 7, "monitoredAt": "2026-12-01T11:59:00.000Z"}}'),
  (id('62', 3), 1, id('10', 1), id('60', 3), id('61', 1), ago(298), '{
    "step-one": {"isOnline": false, "failureCause": "Timed out"}}'),
  (id('62', 4), 1, id('10', 1), id('60', 3), id('61', 2), ago(297), NULL),
  (id('62', 5), 1, id('10', 1), id('60', 3), id('61', 3), ago(296), '{
    "step-one": {"isOnline": true, "responseTimeInMs": 5, "monitoredAt": "2026-12-01T11:59:00.000Z"}}');

INSERT INTO "NetworkSiteLink" ("_id", version, "projectId", name, "fromSiteId", "toSiteId",
  "monitorId", "createdAt") VALUES
  (id('44', 1), 1, id('10', 1), 'Berlin - Munich', id('40', 2), id('40', 3), id('60', 3), ago(90)),
  (id('44', 2), 1, id('10', 1), NULL, id('40', 1), id('40', 7), NULL, ago(89)),
  (id('44', 3), 1, id('10', 1), 'Backup line', id('40', 3), id('40', 2), id('60', 4), ago(88)),
  (id('44', 4), 1, id('10', 1), 'Riser', id('40', 5), id('40', 6), id('60', 1), ago(87)),
  (id('44', 5), 1, id('10', 1), 'Head office - Munich', id('40', 4), id('40', 3), NULL, ago(86));

INSERT INTO "Label" ("_id", version, "projectId", name, slug, color) VALUES
  (id('70', 1), 1, id('10', 1), 'Core', 'core', '#000001'),
  (id('70', 2), 1, id('10', 1), 'Access point', 'access-point', '#000002'),
  (id('70', 3), 1, id('10', 1), 'Camera', 'camera', '#000003');

INSERT INTO "NetworkDeviceRole" ("_id", version, "projectId", name, slug, key, "topologyShape",
  "topologyIcon", "isCoreLayer", "isSnmpWalkable", "order") VALUES
  (id('55', 1), 1, id('10', 1), 'Access switch', 'access-switch', 'switch', 'rounded-square', 'switch',
    false, true, 1),
  (id('55', 2), 1, id('10', 1), 'Lab router', 'lab-router', 'lab-router', 'hexagon', 'router',
    true, true, 2);

INSERT INTO "NetworkDevice" ("_id", version, "projectId", name, slug, hostname, "createdAt",
  "siteId", "monitoringMethod", "monitorId", "currentMonitorStatusId", "isReachable",
  "isSnmpReachable", "lastPolledAt", "lastSeenAt", "lastSnmpSeenAt", "pollingIntervalInMinutes",
  "interfacesUp", "interfacesDown", vendor, "sysName", "sysDescr", "sysObjectId", "serialNumber",
  "macAddress", "networkDeviceRoleId", "walkInterfaces", "collectEndpoints", "isArchived",
  "lldpNeighbors", "cdpNeighbors", "discoveredDetails") VALUES
  (id('50', 1), 1, id('10', 1), 'core-sw-1', 'core-sw-1', '10.0.0.1', ago(1000),
    id('40', 4), 'Probe', NULL, id('20', 1), true,
    true, ago(2), ago(2), ago(2), 5,
    1, 1, 'Cisco', 'core-sw-1.example.com', 'Cisco IOS Software, Catalyst L3 Switch Software',
    '1.3.6.1.4.1.9.1.1745', 'FOC0000AAAA', NULL, NULL, true, true, false,
    '[{"localInterfaceIndex": 1, "remoteChassisId": "aa:bb:cc:00:02:01", "remotePortId": "Gi0/1",
       "remoteSysName": "acc-sw-1.example.com"}]',
    '[{"localInterfaceIndex": 1, "remoteDeviceId": "acc-sw-1", "remotePortId": "GigabitEthernet0/1",
       "remotePlatform": "cisco C9200L-24T-4G"},
      {"localInterfaceIndex": 2, "remoteDeviceId": "SEP001122334455", "remotePortId": "Port 1",
       "remotePlatform": "Cisco IP Phone 8841", "remoteIpAddress": "10.0.0.77"}]', NULL),
  (id('50', 2), 1, id('10', 1), 'acc-sw-1', 'acc-sw-1', '10.0.0.2', ago(999),
    id('40', 5), 'Probe', NULL, NULL, true,
    false, ago(2), ago(2), ago(400), NULL,
    2, 0, 'Cisco', 'acc-sw-1', NULL,
    NULL, NULL, NULL, id('55', 1), true, true, false,
    '[{"localInterfaceIndex": 1, "remoteChassisId": "aa:bb:cc:00:01:01", "remotePortId": "Gi0/1",
       "remoteSysName": "core-sw-1"},
      {"localInterfaceIndex": 2, "remoteChassisId": "00:de:ad:be:ef:01", "remoteSysName": "old-hub"}]',
    NULL, NULL),
  (id('50', 3), 1, id('10', 1), 'edge-fw-1', 'edge-fw-1', '10.0.0.3', ago(998),
    id('40', 6), 'Probe', NULL, NULL, false,
    false, ago(2), ago(2880), ago(2880), 5,
    0, 3, 'Fortinet', 'edge-fw-1', 'FortiGate-60F',
    NULL, NULL, NULL, NULL, true, false, false, NULL, NULL, NULL),
  -- Its status is its monitor's, and it is known by its MAC alone.
  (id('50', 4), 1, id('10', 1), 'cam-lobby', 'cam-lobby', '10.0.0.4', ago(997),
    id('40', 2), 'Monitor', id('60', 1), id('20', 3), NULL,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, 'AA:BB:CC:00:00:04', NULL, false, false, false, NULL, NULL, NULL),
  -- Never polled yet.
  (id('50', 5), 1, id('10', 1), 'ap-new', 'ap-new', '10.0.0.5', ago(996),
    id('40', 3), 'Probe', NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, 5,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, false, false, false, NULL, NULL, NULL),
  -- Its polling was turned off: when it was last polled and seen is kept, what that poll found
  -- is not.
  (id('50', 6), 1, id('10', 1), 'ap-silent', 'ap-silent', '10.0.0.6', ago(995),
    id('40', 3), 'Probe', NULL, NULL, NULL,
    NULL, ago(90), ago(95), NULL, 5,
    NULL, NULL, 'Ubiquiti', NULL, NULL,
    NULL, NULL, NULL, NULL, false, false, false, NULL, NULL, NULL),
  (id('50', 7), 1, id('10', 1), 'lab-router', 'lab-router', 'lab-router.example.com', ago(994),
    NULL, 'Probe', NULL, NULL, true,
    true, ago(1), ago(1), ago(1), 5,
    4, 2, '  ', NULL, NULL,
    NULL, NULL, NULL, id('55', 2), true, false, false, NULL, NULL, NULL),
  (id('50', 8), 1, id('10', 1), 'old-switch', 'old-switch', '10.0.0.8', ago(993),
    id('40', 3), 'Probe', NULL, NULL, false,
    false, ago(9000), ago(9000), NULL, 5,
    0, 9, 'Cisco', NULL, NULL,
    NULL, NULL, NULL, NULL, true, true, true, NULL, NULL, NULL),
  -- Nothing checks its monitor: what that says is what its last check saw.
  (id('50', 9), 1, id('10', 1), 'ap-meeting', 'ap-meeting', '10.0.0.9', ago(992),
    id('40', 3), 'Monitor', id('60', 2), id('20', 2), NULL,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, false, false, false, NULL, NULL, NULL),
  (id('50', 10), 1, id('10', 1), 'ms-munich', 'ms-munich', '10.0.1.10', ago(991),
    id('40', 3), 'Probe', NULL, NULL, true,
    NULL, ago(3), ago(3), NULL, 5,
    NULL, NULL, NULL, NULL, NULL,
    NULL, NULL, NULL, NULL, false, false, false, NULL, NULL,
    '{"controller": {"provider": "meraki", "readAt": "2026-12-01T11:00:00.000Z",
        "readBy": {"type": "networkController", "id": "71000000-0000-4000-8000-000000000001",
          "name": "Example Meraki"},
        "values": {"model": "MS120-8", "serialNumber": "Q2XX-0000-0001",
          "macAddress": "AA:BB:CC:00:10:01"}},
      "controllerLinks": {"provider": "meraki", "readAt": "2026-12-01T11:00:00.000Z",
        "readBy": {"type": "networkController", "id": "71000000-0000-4000-8000-000000000001",
          "name": "Example Meraki"},
        "links": [{"protocols": ["lldp", "cdp"], "port": "8", "peerName": "core-sw-1",
          "peerPort": "Gi0/3"}]}}'),
  (id('50', 11), 1, id('10', 2), 'another-switch', 'another-switch', '10.0.0.1', ago(990),
    id('40', 9), 'Probe', NULL, NULL, true,
    true, ago(1), ago(1), ago(1), 5,
    1, 0, 'Cisco', NULL, NULL,
    NULL, NULL, NULL, NULL, true, true, false, NULL, NULL, NULL);
UPDATE "NetworkDevice" SET "isPollingEnabled" = false WHERE "_id" = id('50', 6);
INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId") VALUES
  (id('50', 1), id('70', 1)),
  (id('50', 4), id('70', 3)),
  (id('50', 5), id('70', 2)),
  (id('50', 6), id('70', 2));

INSERT INTO "NetworkInterface" ("_id", version, "projectId", "networkDeviceId", "interfaceIndex",
  name, "macAddress", "isOperationallyUp", "isAdministrativelyUp", "speedInMbps",
  "utilizationPercent", "inRateMbps", "outRateMbps", "errorsPerSecond", "createdAt") VALUES
  (id('51', 1), 1, id('10', 1), id('50', 1), 1, 'Gi0/1', 'aa:bb:cc:00:01:01', true, true, 1000,
    12.5, 120.25, 3.5, 0, ago(800)),
  (id('51', 2), 1, id('10', 1), id('50', 1), 2, 'Gi0/2', NULL, false, true, 1000,
    NULL, NULL, NULL, NULL, ago(799)),
  -- Switched off by somebody: that is no fault.
  (id('51', 3), 1, id('10', 1), id('50', 1), 3, 'Gi0/3', NULL, false, false, 1000,
    NULL, NULL, NULL, NULL, ago(798)),
  (id('51', 4), 1, id('10', 1), id('50', 2), 1, 'Gi0/1', 'aa:bb:cc:00:02:01', true, true, 1000,
    11, 3.5, 118, 0.25, ago(797)),
  (id('51', 5), 1, id('10', 1), id('50', 2), 2, 'Gi0/2', 'aa:bb:cc:00:02:02', true, true, 100,
    1, 0.5, 0.75, 0, ago(796));

INSERT INTO "NetworkEndpoint" ("_id", version, "projectId", "macAddress", "ipAddress", vendor,
  classification, "vlanId", "attachedNetworkDeviceId", "attachedInterfaceIndex",
  "attachedPortName", "lastSeenAt", hostname, "siteId", "createdAt") VALUES
  (id('52', 1), 1, id('10', 1), 'AA:BB:CC:00:00:21', '10.0.0.21', 'HP', 'Printer', 20,
    id('50', 1), 2, 'Gi0/2', ago(5), 'printer-1', id('40', 4), ago(700)),
  -- The camera, seen on a port.
  (id('52', 2), 1, id('10', 1), 'AA:BB:CC:00:00:04', '10.0.0.4', 'Axis', 'Camera', 20,
    id('50', 2), 2, 'Gi0/2', ago(5), NULL, id('40', 5), ago(699)),
  -- Taken off the map.
  (id('52', 3), 1, id('10', 1), 'AA:BB:CC:00:00:23', NULL, NULL, NULL, NULL,
    id('50', 2), 2, 'Gi0/2', ago(5), NULL, id('40', 5), ago(698)),
  -- Not seen for days.
  (id('52', 4), 1, id('10', 1), 'AA:BB:CC:00:00:24', '10.0.0.24', 'Dell', 'Workstation', 30,
    id('50', 1), 2, 'Gi0/2', ago(5000), NULL, id('40', 4), ago(697));

INSERT INTO "NetworkTopologySuppression" ("_id", version, "projectId", "nodeKey") VALUES
  (id('56', 1), 1, id('10', 1), 'endpoint:' || id('52', 3)),
  (id('56', 2), 1, id('10', 1), 'unmanaged:old-hub');

INSERT INTO "NetworkDeviceLink" ("_id", version, "projectId", name, "fromDeviceId", "toDeviceId",
  "parentDeviceId", "fromPortName", "toPortName", "monitorId", "createdAt") VALUES
  (id('53', 1), 1, id('10', 1), 'Internet', id('50', 1), id('50', 3), id('50', 3), 'Gi0/2', 'wan1',
    id('60', 3), ago(600)),
  (id('53', 2), 1, id('10', 1), NULL, id('50', 10), id('50', 9), NULL, NULL, NULL, id('60', 4),
    ago(599));

INSERT INTO "NetworkDeviceLinkRule" ("_id", version, "projectId", name, "isEnabled", scope,
  "createdAt") VALUES
  (id('54', 1), 1, id('10', 1), 'Access points hang off the core', true, 'Project', ago(550)),
  (id('54', 2), 1, id('10', 1), 'Cameras hang off the core of their site', true, 'Site', ago(549)),
  (id('54', 3), 1, id('10', 1), 'Turned off', false, 'Project', ago(548));
INSERT INTO "NetworkDeviceLinkRuleChildLabel" ("networkDeviceLinkRuleId", "labelId") VALUES
  (id('54', 1), id('70', 2)), (id('54', 2), id('70', 3)), (id('54', 3), id('70', 3));
INSERT INTO "NetworkDeviceLinkRuleParentLabel" ("networkDeviceLinkRuleId", "labelId") VALUES
  (id('54', 1), id('70', 1)), (id('54', 2), id('70', 1)), (id('54', 3), id('70', 1));
