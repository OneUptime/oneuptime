-- More devices that the network of network_pages.sql has seen, for the Discovered Devices page.
-- Node's answers about them are in discovered_devices.json (`discovered_devices_pg.rs`).

-- A MAC as Cisco writes one, and one two devices have: the older of them is the one it is.
UPDATE "NetworkDevice" SET "macAddress" = 'aabb.cc00.0110' WHERE "_id" = id('50', 10);
UPDATE "NetworkDevice" SET "macAddress" = 'AA:BB:CC:00:00:57' WHERE "_id" IN (id('50', 5), id('50', 7));
INSERT INTO "NetworkDevice" ("_id", version, "projectId", name, slug, hostname, "createdAt",
  "macAddress", "isArchived", "deletedAt") VALUES
  -- At no site.
  (id('50', 12), 1, id('10', 1), 'vpn-gateway', 'vpn-gateway', ' 192.168.1.1 ', ago(900), NULL,
    false, NULL),
  (id('50', 13), 1, id('10', 1), 'spare', 'spare', '10.0.9.1', ago(2000), 'AA:BB:CC:00:00:61',
    true, NULL),
  (id('50', 14), 1, id('10', 1), 'gone', 'gone', '10.0.9.2', ago(2000), 'AA:BB:CC:00:00:61',
    false, ago(1500)),
  (id('50', 15), 1, id('10', 2), 'theirs', 'theirs', '10.0.9.3', ago(2000), 'AA:BB:CC:00:00:61',
    false, NULL);

UPDATE "NetworkEndpoint" SET "firstSeenAt" = "createdAt" WHERE "projectId" = id('10', 1);
INSERT INTO "NetworkEndpoint" ("_id", version, "projectId", "macAddress", "ipAddress", vendor,
  classification, hostname, "siteId", "attachedNetworkDeviceId", "attachedPortName", "vlanId",
  "attachmentSource", "firstSeenAt", "lastSeenAt", "deletedAt") VALUES
  -- At the address of a network device of its site, seen by a walk an hour ago at most.
  (id('52', 5), 1, id('10', 1), 'AA:BB:CC:00:00:25', '10.0.0.9', 'Verifone', NULL, 'till-1',
    id('40', 3), id('50', 2), 'Gi0/5', 20, NULL, ago(4000), ago(60), NULL),
  -- The same address at another site.
  (id('52', 6), 1, id('10', 1), 'AA:BB:CC:00:00:26', '10.0.0.9', 'verifone', NULL, 'till-2',
    id('40', 4), id('50', 1), 'Gi0/6', 20, '', ago(3999), ago(1), NULL),
  -- Seen by a walk longer ago: the address may be somebody else's by now.
  (id('52', 7), 1, id('10', 1), 'AA:BB:CC:00:00:27', '10.0.0.5', 'Verifone', NULL, 'till-3',
    id('40', 3), id('50', 2), 'Gi0/7', NULL, NULL, ago(3998), ago(61), NULL),
  -- A network controller is read less often.
  (id('52', 8), 1, id('10', 1), 'AA:BB:CC:00:00:28', '10.0.0.6', 'Apple', NULL, 'phone-1',
    id('40', 3), id('50', 10), NULL, 40, 'meraki', ago(3997), ago(360), NULL),
  (id('52', 9), 1, id('10', 1), 'AA:BB:CC:00:00:29', '10.0.1.10', 'Apple', NULL, 'phone-2',
    id('40', 3), id('50', 10), NULL, 40, 'meraki', ago(3996), ago(361), NULL),
  -- At the address of a network device that is archived.
  (id('52', 10), 1, id('10', 1), 'AA:BB:CC:00:00:30', '10.0.0.8', NULL, NULL, NULL,
    id('40', 3), id('50', 2), 'Gi0/8', NULL, NULL, ago(3995), ago(2), NULL),
  -- Known by its MAC, however either is written, wherever and whenever it was seen.
  (id('52', 11), 1, id('10', 1), 'AA-BB-CC-00-01-10', NULL, 'Cisco Meraki', NULL, 'ms-munich',
    id('40', 4), id('50', 1), 'Gi0/9', 1, NULL, ago(90000), ago(80000), NULL),
  (id('52', 12), 1, id('10', 1), 'AA:BB:CC:00:00:57', '172.16.0.7', NULL, NULL, NULL,
    NULL, id('50', 1), 'Gi0/10', NULL, NULL, ago(3994), ago(3), NULL),
  -- At no site, as the network device at its address; and that address at a site.
  (id('52', 13), 1, id('10', 1), 'AA:BB:CC:00:00:31', ' 192.168.1.1 ', NULL, NULL, NULL,
    NULL, id('50', 7), 'eth0', NULL, NULL, ago(3993), ago(4), NULL),
  (id('52', 14), 1, id('10', 1), 'AA:BB:CC:00:00:32', '192.168.1.1', NULL, NULL, NULL,
    id('40', 2), id('50', 7), 'eth0', NULL, NULL, ago(3992), ago(4), NULL),
  -- Names with what a search or a pattern would take for something else.
  (id('52', 15), 1, id('10', 1), 'AA:BB:CC:00:00:33', '10.0.0.110', ' Acme! ', '  ',
    ' Front_desk 100% ', id('40', 4), id('50', 1), ' ', 0, NULL, ago(3991), ago(10), NULL),
  (id('52', 16), 1, id('10', 1), 'AA:BB:CC:00:00:34', '10.0.0.11', 'Acme', 'frontXdesk',
    'desk-100', id('40', 4), id('50', 1), 'Gi0/11', NULL, NULL, ago(3990), ago(10), NULL),
  -- An address that is no four numbers.
  (id('52', 17), 1, id('10', 1), 'AA:BB:CC:00:00:35', 'fe80::1', NULL, NULL, NULL,
    id('40', 4), id('50', 1), 'Gi0/12', NULL, NULL, ago(3989), ago(12), NULL),
  -- Never said when it was seen.
  (id('52', 18), 1, id('10', 1), 'AA:BB:CC:00:00:36', '10.0.0.4', NULL, NULL, NULL,
    id('40', 2), id('50', 1), NULL, NULL, NULL, NULL, NULL, NULL),
  -- Of network devices that are archived, deleted and another project's.
  (id('52', 19), 1, id('10', 1), 'AA:BB:CC:00:00:61', NULL, NULL, NULL, NULL,
    NULL, id('50', 1), NULL, NULL, NULL, ago(3988), ago(20), NULL),
  -- Deleted, and another project's.
  (id('52', 20), 1, id('10', 1), 'AA:BB:CC:00:00:37', '10.0.0.37', NULL, NULL, 'left',
    NULL, id('50', 1), NULL, NULL, NULL, ago(3987), ago(5), ago(1)),
  (id('52', 21), 1, id('10', 2), 'AA:BB:CC:00:00:38', '10.0.0.38', NULL, NULL, 'theirs',
    NULL, id('50', 11), NULL, NULL, NULL, ago(3986), ago(5), NULL);

INSERT INTO "NetworkTopologySuppression" ("_id", version, "projectId", "nodeKey") VALUES
  -- One that is monitored since: the map draws the network device.
  (id('56', 3), 1, id('10', 1), 'endpoint:' || id('52', 2)),
  (id('56', 4), 1, id('10', 1), 'endpoint:' || id('52', 16)),
  -- Another project's.
  (id('56', 5), 1, id('10', 2), 'endpoint:' || id('52', 6)),
  (id('56', 6), 1, id('10', 2), 'endpoint:' || id('52', 21));
