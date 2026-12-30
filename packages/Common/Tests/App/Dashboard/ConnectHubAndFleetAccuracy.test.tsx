import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { hasDatabaseServerCollector } from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";

/*
 * What the setup guides and Fleet's reading promise (#12003). The Fleet page
 * itself is in FleetConsole.test.tsx, what it reads in FleetSources.test.ts.
 */

const DASHBOARD_PAGES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Dashboard/src/Pages",
);

const NINE_INFRA_DOCS_PAGES: ReadonlyArray<string> = [
  "Kubernetes",
  "Docker",
  "Database",
  "DockerSwarm",
  "Podman",
  "Ceph",
  "Proxmox",
  "VMware",
  "OpenStack",
];

describe("Connect Hub AddResourceGuide wiring on all 9 Infra Documentation pages (#12003)", () => {
  test.each([...NINE_INFRA_DOCS_PAGES])(
    "Pages/%s/Documentation.tsx renders <AddResourceGuide onboarding={...} /> for live connection verification",
    (product: string) => {
      const filePath: string = path.join(
        DASHBOARD_PAGES_DIR,
        product,
        "Documentation.tsx",
      );
      const source: string = fs.readFileSync(filePath, "utf8");

      expect(source).toContain("AddResourceGuide");
      expect(source).toContain("<AddResourceGuide");
      expect(source).toContain("onboarding=");
    },
  );
});

describe("FleetDataLoader passive DatabaseServer filtering (#12003)", () => {
  test("excludes passively-discovered databases with no collector fields so they never raise false-positive Disconnected alarms", () => {
    const passiveDb: DatabaseServer = new DatabaseServer();
    passiveDb._id = "db-passive";
    passiveDb.name = "orders-pg";
    passiveDb.lastSeenAt = new Date();

    const activeDbWithStatus: DatabaseServer = new DatabaseServer();
    activeDbWithStatus._id = "db-status";
    activeDbWithStatus.otelCollectorStatus = "connected";

    const activeDbWithVersion: DatabaseServer = new DatabaseServer();
    activeDbWithVersion._id = "db-version";
    activeDbWithVersion.agentVersion = "1.2.3";

    const activeDbWithHeartbeat: DatabaseServer = new DatabaseServer();
    activeDbWithHeartbeat._id = "db-heartbeat";
    activeDbWithHeartbeat.collectorLastSeenAt = new Date();

    expect(hasDatabaseServerCollector(passiveDb)).toBe(false);
    expect(hasDatabaseServerCollector(activeDbWithStatus)).toBe(true);
    expect(hasDatabaseServerCollector(activeDbWithVersion)).toBe(true);
    expect(hasDatabaseServerCollector(activeDbWithHeartbeat)).toBe(true);
  });
});
