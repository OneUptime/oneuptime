import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { readRustModuleSource } from "Common/Tests/Helpers/RustSource";

/*
 * ONE RULE FOR "THE STATUS PAGE SHOWS THE POSTMORTEM".
 *
 * Three places decide it: the status page, which shows the postmortem; the
 * incident service, which tells subscribers once, when an update publishes
 * it; and the send job, which skips one the status page would not show.
 * Each used to have its own check (the switch alone, the note's mere
 * presence on an update, the switch plus a trimmed note), so a save of an
 * unchanged postmortem re-sent it, and a postmortem switched on without a
 * note sent an empty one. They now all ask IncidentPostmortemPublication,
 * and this keeps them asking it - for a postmortem that waits for its hidden
 * incident to be shown too.
 */

const PACKAGES_ROOT: string = path.resolve(__dirname, "../..");
const REPO_ROOT: string = path.resolve(PACKAGES_ROOT, "..");

function read(relativePath: string): string {
  return fs.readFileSync(path.join(PACKAGES_ROOT, relativePath), "utf8");
}

function readRepo(relativePath: string): string {
  const fullPath: string = path.join(REPO_ROOT, relativePath);

  if (relativePath.startsWith("rust/")) {
    return readRustModuleSource(fullPath);
  }

  return fs.readFileSync(fullPath, "utf8");
}

const STATUS_PAGE_DETAIL: string =
  "App/FeatureSet/StatusPage/src/Pages/Incidents/Detail.tsx";
const RUST_INCIDENT_HOOKS: string =
  "rust/crates/ou-domain-incidents/src/hooks/records";
const RUST_INCIDENT_WORKER: string =
  "rust/crates/ou-workers/src/executors/incidents.rs";
const RUST_SUBSCRIBER_WORKER: string =
  "rust/crates/ou-workers/src/executors/status_page_subscribers";

describe("the postmortem's one publication rule", () => {
  test("the status page shows the postmortem by it", () => {
    const source: string = read(STATUS_PAGE_DETAIL);

    expect(source).toContain(
      'import IncidentPostmortemPublication from "Common/Types/StatusPage/IncidentPostmortemPublication";',
    );
    expect(source).toContain(
      "IncidentPostmortemPublication.isPublished(incident)",
    );
    // Its own copy of the check is gone.
    expect(source).not.toMatch(/postmortemNote\.trim\(\)\s*!==\s*""/);
  });

  test("the Rust incident hooks require both showPostmortemOnStatusPage and a non-empty note", () => {
    const hooks: string = readRepo(RUST_INCIDENT_HOOKS);
    const worker: string = readRepo(RUST_INCIDENT_WORKER);
    const subscriberWorker: string = readRepo(RUST_SUBSCRIBER_WORKER);

    expect(hooks).toContain(
      'to_stored_boolean(data.get("showPostmortemOnStatusPage")) == Some(true) && !note.is_empty()',
    );
    expect(worker).toContain(
      "SubscriberNotificationJobKind::IncidentPostmortemPublished",
    );
    expect(subscriberWorker).toContain('"isVisibleOnStatusPage"');
  });

  test("the dashboard says a postmortem waits for its incident by the rule", () => {
    const postmortemPage: string = read(
      "App/FeatureSet/Dashboard/src/Pages/Incidents/View/Postmortem.tsx",
    );
    const settingsPage: string = read(
      "App/FeatureSet/Dashboard/src/Pages/Incidents/View/Settings.tsx",
    );

    expect(postmortemPage).toContain(
      "IncidentPostmortemPublication.isWaitingForIncidentToShow(",
    );
    expect(postmortemPage).toContain(
      "IncidentPostmortemPublication.hiddenIncidentLabel",
    );
    expect(postmortemPage).toContain("isWaiting={isWaitingForIncident}");
    expect(settingsPage).toContain(
      "IncidentPostmortemPublication.isSentBySwitchingVisibilityOn(",
    );
    expect(settingsPage).toContain(
      "IncidentPostmortemPublication.sendsOnShowDescription",
    );
  });
});
