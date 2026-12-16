import { SettingNoLongerReadDefinition } from "../../../packages/Common/Types/Configuration/Setting";

/*
 * SETTINGS ONEUPTIME READ ONCE AND NOTHING READS NOW (#14400).
 *
 * The Node.js server read about 970 settings; the Rust server that took
 * its place in 18.8.0 reads the ones that still set something. Each one
 * here sets nothing any more, so it is in no template, compose file or
 * chart value, and:
 *
 *   - the server names it at start when it is set (from
 *     rust/crates/ou-config/src/settings_not_read.txt);
 *   - npm start, npm run doctor and oneuptime doctor name it when
 *     config.env sets it to a value of the install's own, and npm run
 *     update names each line config.env still has of it
 *     (SettingRegistry.json's notRead);
 *   - the Helm chart names an extraEnv entry that sets it, and a value of
 *     the chart's that set it (files/settings-not-read.txt);
 *   - the docs' settings reference lists it, with why.
 *
 * `npm run generate-settings` fails when the code reads one of these
 * again (Scripts/Settings/Config/ReadByCode.ts): it is then a setting of
 * the list's again, in its group's file.
 */
export const SETTINGS_NO_LONGER_READ: ReadonlyArray<SettingNoLongerReadDefinition> =
  [
    {
      name: "FLUENT_LOGS_CONCURRENCY",
      why: "Nothing in OneUptime read it.",
      lastShippedIn: "18.4.0",
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_REQUESTS_PER_MONITOR",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so no requests wait per monitor to be bounded (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxPendingRequestsPerMonitor"],
    },
    {
      name: "INCOMING_REQUEST_MAX_PENDING_MEGABYTES_PER_MONITOR",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so no requests wait per monitor to be bounded (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxPendingMegabytesPerMonitor"],
    },
    {
      name: "INCOMING_REQUEST_MAX_REQUESTS_PER_JOB",
      why: "OneUptime evaluates each request an Incoming Request monitor receives as a job of its own, so there is no job of many requests to bound (#14207).",
      lastShippedIn: "18.7.0",
      helm: ["incomingRequests.maxRequestsPerJob"],
    },
  ];
