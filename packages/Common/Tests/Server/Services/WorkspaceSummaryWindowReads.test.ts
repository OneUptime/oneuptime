import WorkspaceNotificationSummaryService, {
  Service as WorkspaceNotificationSummaryServiceClass,
} from "../../../Server/Services/WorkspaceNotificationSummaryService";
import { SUMMARY_LIST_LIMIT } from "../../../Server/Utils/Workspace/WorkspaceSummaryWindowTally";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceNotificationSummaryItem from "../../../Types/Workspace/NotificationSummary/WorkspaceNotificationSummaryItem";
import WorkspaceNotificationSummaryType from "../../../Types/Workspace/NotificationSummary/WorkspaceNotificationSummaryType";
import {
  ConditionType,
  NotificationRuleConditionCheckOn,
} from "../../../Types/Workspace/NotificationRules/NotificationRuleCondition";
import {
  ALERT_STATE_IDS,
  INCIDENT_STATE_IDS,
} from "../TestingUtils/Services/ProjectStatesHelper";
import {
  CHECKOUT,
  CRITICAL,
  fillWorld,
  MAJOR,
  MINOR,
  PAYMENTS,
  SEARCH,
} from "./WorkspaceSummaryWindowFixture";
import {
  SUMMARY_SCENARIOS,
  SummaryScenario,
  summaryLinesOf,
} from "./WorkspaceSummaryWindowScenarios";
import WorkspaceSummaryWindowWorld, {
  DASHBOARD_URL,
  idOf,
  micros,
  Named,
  PROJECT_ID,
  TimelineRead,
  WindowRead,
  WorldRecord,
  WorldTimelineRow,
} from "./WorkspaceSummaryWindowWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

/*
 * A WORKSPACE SUMMARY READS ITS WINDOW A PAGE AT A TIME, AND SAYS WHAT IT
 * ALWAYS SAID (#12328).
 *
 * A summary read every record of its window at once - a year of a busy
 * project's alerts is hundreds of thousands of rows - with their labels
 * and monitors joined in, then read their timelines and linked resources
 * naming every one of them in a single statement, which Postgres refuses
 * past 65,535 ids; and it listed every record, one block each, which Slack
 * posts as one message per 50 blocks. Now it reads a page of records at a
 * time, newest first, with what that page needs, keeps the counts, and
 * lists the 50 newest records, then a line saying how many more there were.
 *
 * Every summary of WorkspaceSummaryWindowFixture's month below says, line
 * for line, what it said when it read the whole window at once: BEFORE was
 * written down from the summary as it was, before this change. Read a
 * record, two, three or five at a time, it still does - with records
 * created in the same millisecond, and the same microsecond, across the
 * pages.
 */

const BEFORE: Record<string, Array<string>> = {
  "incidents, everything": [
    "**Total:** 7 incidents  ·  **Open:** 4  ·  **Resolved:** 3",
    "**By Severity:**  Minor: **2**  ·  Critical: **2**  ·  Major: **2**  ·  Unknown: **1**",
    "**By State:**  Created: **2**  ·  Acknowledged: **2**  ·  Resolved: **2**  ·  Closed: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **10h 35m**  _(5 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **17h 45m**  _(3 resolved)_",
    "**Resources Affected (5):**  Search, Payments, Checkout API, web-01, db-01",
    "---",
    "**[INC-102 — Search slow](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000102)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet acknowledged_  ·  _Not yet resolved_",
    "**[INC-103 — Payments timeouts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000103)**\nSeverity: **Critical**  ·  State: **Acknowledged**\nAck: **oncall@example.com** in 12m  ·  _Not yet resolved_",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nAck: **Ada Lovelace** in 7m  ·  Resolved: **Bo Diddley** in 1h 37m",
    "**[INC-104 — Payments and search down](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000104)**\nSeverity: **Major**  ·  State: **Acknowledged**\nAck: **Bo Diddley** in 1h 1m  ·  _Not yet resolved_",
    "**[INC-105 — Search errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000105)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet acknowledged_  ·  _Not yet resolved_",
    "**[INC-106 — Disk full](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000106)**\nState: **Closed**\nAck: **Cy Twombly** in 3h 7m  ·  Resolved: **Cy Twombly** in 3h 7m",
    "**[INC-107 — Database failover](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000107)**\nSeverity: **Major**  ·  State: **Resolved**\nAck: **Ada Lovelace** in 2d 30m  ·  Resolved: **Ada Lovelace** in 2d 30m",
  ],
  "incidents with a label, or on a monitor with a label": [
    "**Total:** 4 incidents  ·  **Open:** 3  ·  **Resolved:** 1",
    "**By Severity:**  Minor: **2**  ·  Critical: **1**  ·  Major: **1**",
    "**By State:**  Created: **2**  ·  Resolved: **1**  ·  Acknowledged: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **34m**  _(2 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **1h 37m**  _(1 resolved)_",
    "**Resources Affected (4):**  Search, Checkout API, Payments, web-01",
    "---",
    "**[INC-102 — Search slow](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000102)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet acknowledged_  ·  _Not yet resolved_",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nAck: **Ada Lovelace** in 7m  ·  Resolved: **Bo Diddley** in 1h 37m",
    "**[INC-104 — Payments and search down](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000104)**\nSeverity: **Major**  ·  State: **Acknowledged**\nAck: **Bo Diddley** in 1h 1m  ·  _Not yet resolved_",
    "**[INC-105 — Search errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000105)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet acknowledged_  ·  _Not yet resolved_",
  ],
  "incidents Ada owns": [
    "**Total:** 2 incidents  ·  **Open:** 0  ·  **Resolved:** 2",
    "**By Severity:**  Critical: **1**  ·  Major: **1**",
    "**By State:**  Resolved: **2**",
    "**MTTA (Mean Time to Acknowledge):**  **1d 19m**  _(2 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **1d 1h 4m**  _(2 resolved)_",
    "**Resources Affected (3):**  Checkout API, web-01, db-01",
    "---",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nAck: **Ada Lovelace** in 7m  ·  Resolved: **Bo Diddley** in 1h 37m",
    "**[INC-107 — Database failover](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000107)**\nSeverity: **Major**  ·  State: **Resolved**\nAck: **Ada Lovelace** in 2d 30m  ·  Resolved: **Ada Lovelace** in 2d 30m",
  ],
  "incidents with a label that Ada owns": [
    "**Total:** 1 incident  ·  **Open:** 0  ·  **Resolved:** 1",
    "**By Severity:**  Critical: **1**",
    "**By State:**  Resolved: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **7m**  _(1 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **1h 37m**  _(1 resolved)_",
    "**Resources Affected (2):**  Checkout API, web-01",
    "---",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nAck: **Ada Lovelace** in 7m  ·  Resolved: **Bo Diddley** in 1h 37m",
  ],
  "incidents on the Payments monitor": [
    "**Total:** 2 incidents  ·  **Open:** 2  ·  **Resolved:** 0",
    "**By Severity:**  Critical: **1**  ·  Major: **1**",
    "**By State:**  Acknowledged: **2**",
    "**MTTA (Mean Time to Acknowledge):**  **37m**  _(2 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  _No incidents resolved_",
    "**Resources Affected (2):**  Payments, Search",
    "---",
    "**[INC-103 — Payments timeouts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000103)**\nSeverity: **Critical**  ·  State: **Acknowledged**\nAck: **oncall@example.com** in 12m  ·  _Not yet resolved_",
    "**[INC-104 — Payments and search down](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000104)**\nSeverity: **Major**  ·  State: **Acknowledged**\nAck: **Bo Diddley** in 1h 1m  ·  _Not yet resolved_",
  ],
  "incidents whose description mentions payments": [
    "**Total:** 1 incident  ·  **Open:** 0  ·  **Resolved:** 1",
    "**By Severity:**  Critical: **1**",
    "**By State:**  Resolved: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **7m**  _(1 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **1h 37m**  _(1 resolved)_",
    "**Resources Affected (2):**  Checkout API, web-01",
    "---",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nAck: **Ada Lovelace** in 7m  ·  Resolved: **Bo Diddley** in 1h 37m",
  ],
  "incidents: the count and the list": [
    "**Total:** 7 incidents  ·  **Open:** 4  ·  **Resolved:** 3",
    "---",
    "**[INC-102 — Search slow](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000102)**\nSeverity: **Minor**  ·  State: **Created**",
    "**[INC-103 — Payments timeouts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000103)**\nSeverity: **Critical**  ·  State: **Acknowledged**",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026",
    "**[INC-104 — Payments and search down](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000104)**\nSeverity: **Major**  ·  State: **Acknowledged**",
    "**[INC-105 — Search errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000105)**\nSeverity: **Minor**  ·  State: **Created**",
    "**[INC-106 — Disk full](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000106)**\nState: **Closed**",
    "**[INC-107 — Database failover](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000107)**\nSeverity: **Major**  ·  State: **Resolved**",
  ],
  "incidents: the list and who resolved them": [
    "---",
    "**[INC-102 — Search slow](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000102)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet resolved_",
    "**[INC-103 — Payments timeouts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000103)**\nSeverity: **Critical**  ·  State: **Acknowledged**\n_Not yet resolved_",
    "**[INC-101 — Checkout errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000101)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Declared: Nov 20, 2026\nResolved: **Bo Diddley** in 1h 37m",
    "**[INC-104 — Payments and search down](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000104)**\nSeverity: **Major**  ·  State: **Acknowledged**\n_Not yet resolved_",
    "**[INC-105 — Search errors](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000105)**\nSeverity: **Minor**  ·  State: **Created**\n_Not yet resolved_",
    "**[INC-106 — Disk full](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000106)**\nState: **Closed**\nResolved: **Cy Twombly** in 3h 7m",
    "**[INC-107 — Database failover](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/12328000-0000-4000-8000-000000000107)**\nSeverity: **Major**  ·  State: **Resolved**\nResolved: **Ada Lovelace** in 2d 30m",
  ],
  "alerts, everything": [
    "**Total:** 5 alerts  ·  **Open:** 3  ·  **Resolved:** 2",
    "**By Severity:**  Critical: **1**  ·  Major: **2**  ·  Unknown: **1**  ·  Minor: **1**",
    "**By State:**  Acknowledged: **1**  ·  Resolved: **1**  ·  Created: **2**  ·  Closed: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **17m**  _(3 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **34m**  _(2 resolved)_",
    "**Resources Affected (5):**  Search, Checkout API, Payments, web-01, db-01",
    "---",
    "**[ALR-203 — Latency high](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000203)**\nSeverity: **Critical**  ·  State: **Acknowledged**  ·  Created: Nov 21, 2026\nAck: **Bo Diddley** in 1m  ·  _Not yet resolved_",
    "**[ALR-201 — CPU high](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000201)**\nSeverity: **Major**  ·  State: **Resolved**  ·  Created: Nov 21, 2026\nAck: **Ada Lovelace** in 3m  ·  Resolved: **Ada Lovelace** in 20m",
    "**[ALR-202 — Memory high](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000202)**\nSeverity: **Major**  ·  State: **Created**  ·  Created: Nov 21, 2026\n_Not yet acknowledged_  ·  _Not yet resolved_",
    "**[ALR-204 — Queue backlog](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000204)**\nState: **Closed**  ·  Created: Nov 11, 2026\nAck: **System** in 47m  ·  Resolved: **System** in 47m",
    "**[ALR-205 — Certificate expiring](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000205)**\nSeverity: **Minor**  ·  State: **Created**  ·  Created: Nov 3, 2026\n_Not yet acknowledged_  ·  _Not yet resolved_",
  ],
  "critical alerts, or alerts on a monitor with a label": [
    "**Total:** 1 alert  ·  **Open:** 1  ·  **Resolved:** 0",
    "**By Severity:**  Critical: **1**",
    "**By State:**  Acknowledged: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **1m**  _(1 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  _No alerts resolved_",
    "**Resources Affected (1):**  Search",
    "---",
    "**[ALR-203 — Latency high](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000203)**\nSeverity: **Critical**  ·  State: **Acknowledged**  ·  Created: Nov 21, 2026\nAck: **Bo Diddley** in 1m  ·  _Not yet resolved_",
  ],
  "alerts Bo owns": [
    "**Total:** 1 alert  ·  **Open:** 1  ·  **Resolved:** 0",
    "**By Severity:**  Critical: **1**",
    "**By State:**  Acknowledged: **1**",
    "**MTTA (Mean Time to Acknowledge):**  **1m**  _(1 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  _No alerts resolved_",
    "**Resources Affected (1):**  Search",
    "---",
    "**[ALR-203 — Latency high](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/12328000-0000-4000-8000-000000000203)**\nSeverity: **Critical**  ·  State: **Acknowledged**  ·  Created: Nov 21, 2026\nAck: **Bo Diddley** in 1m  ·  _Not yet resolved_",
  ],
  "alerts: the resources they affect": [
    "**Resources Affected (5):**  Search, Checkout API, Payments, web-01, db-01",
  ],
  "alerts: the times to acknowledge and resolve": [
    "**MTTA (Mean Time to Acknowledge):**  **17m**  _(3 acknowledged)_",
    "**MTTR (Mean Time to Resolve):**  **34m**  _(2 resolved)_",
  ],
  "incident episodes, everything": [
    "**Total:** 3 episodes  ·  **Open:** 1  ·  **Resolved:** 2",
    "**By Severity:**  Critical: **1**  ·  Minor: **1**  ·  Major: **1**",
    "**By State:**  Resolved: **1**  ·  Created: **1**  ·  Closed: **1**",
    "**MTTR (Mean Time to Resolve):**  **13h 20m**  _(2 resolved)_",
    "---",
    "**[Checkout outage](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000301)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Created: Nov 19, 2026  ·  Resolved in **2h 30m**",
    "**[Search degradation](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000302)**\nSeverity: **Minor**  ·  State: **Created**  ·  Created: Nov 19, 2026",
    "**[Payments incidents](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000303)**\nSeverity: **Major**  ·  State: **Closed**  ·  Created: Nov 4, 2026  ·  Resolved in **1d 10m**",
  ],
  "incident episodes with a label": [
    "**Total:** 1 episode  ·  **Open:** 0  ·  **Resolved:** 1",
    "**By Severity:**  Critical: **1**",
    "**By State:**  Resolved: **1**",
    "**MTTR (Mean Time to Resolve):**  **2h 30m**  _(1 resolved)_",
    "---",
    "**[Checkout outage](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000301)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Created: Nov 19, 2026  ·  Resolved in **2h 30m**",
  ],
  "incident episodes: the list, states and time to resolve": [
    "**By State:**  Resolved: **1**  ·  Created: **1**  ·  Closed: **1**",
    "**MTTR (Mean Time to Resolve):**  **13h 20m**  _(2 resolved)_",
    "---",
    "**[Checkout outage](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000301)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Created: Nov 19, 2026  ·  Resolved in **2h 30m**",
    "**[Search degradation](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000302)**\nSeverity: **Minor**  ·  State: **Created**  ·  Created: Nov 19, 2026",
    "**[Payments incidents](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/incidents/episodes/12328000-0000-4000-8000-000000000303)**\nSeverity: **Major**  ·  State: **Closed**  ·  Created: Nov 4, 2026  ·  Resolved in **1d 10m**",
  ],
  "alert episodes, everything": [
    "**Total:** 3 episodes  ·  **Open:** 1  ·  **Resolved:** 2",
    "**By Severity:**  Major: **1**  ·  Unknown: **1**  ·  Critical: **1**",
    "**By State:**  Acknowledged: **1**  ·  Resolved: **2**",
    "**MTTR (Mean Time to Resolve):**  **25m**  _(2 resolved)_",
    "---",
    "**[CPU storm](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/episodes/12328000-0000-4000-8000-000000000401)**\nSeverity: **Major**  ·  State: **Acknowledged**  ·  Created: Nov 22, 2026",
    "**[Disk alerts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/episodes/12328000-0000-4000-8000-000000000402)**\nState: **Resolved**  ·  Created: Nov 12, 2026  ·  Resolved in **45m**",
    "**[Network alerts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/episodes/12328000-0000-4000-8000-000000000403)**\nSeverity: **Critical**  ·  State: **Resolved**  ·  Created: Nov 12, 2026  ·  Resolved in **5m**",
  ],
  "alert episodes Ada owns: none": [
    "**Total:** 0 episodes  ·  **Open:** 0  ·  **Resolved:** 0",
    "**MTTR (Mean Time to Resolve):**  _No episodes resolved_",
    "---",
    "_No alert episodes in this period._",
  ],
  "alert episodes Bo owns": [
    "**Total:** 1 episode  ·  **Open:** 0  ·  **Resolved:** 1",
    "**By Severity:**  Unknown: **1**",
    "**By State:**  Resolved: **1**",
    "**MTTR (Mean Time to Resolve):**  **45m**  _(1 resolved)_",
    "---",
    "**[Disk alerts](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/episodes/12328000-0000-4000-8000-000000000402)**\nState: **Resolved**  ·  Created: Nov 12, 2026  ·  Resolved in **45m**",
  ],
  "alert episodes with a label": [
    "**Total:** 1 episode  ·  **Open:** 1  ·  **Resolved:** 0",
    "**By Severity:**  Major: **1**",
    "**By State:**  Acknowledged: **1**",
    "**MTTR (Mean Time to Resolve):**  _No episodes resolved_",
    "---",
    "**[CPU storm](https://oneuptime.example/dashboard/12328000-0000-4000-8000-000000000001/alerts/episodes/12328000-0000-4000-8000-000000000401)**\nSeverity: **Major**  ·  State: **Acknowledged**  ·  Created: Nov 22, 2026",
  ],
};

let world: WorkspaceSummaryWindowWorld;

beforeEach(() => {
  world = new WorkspaceSummaryWindowWorld();
  fillWorld(world);
  world.install();
});

afterEach(() => {
  jest.restoreAllMocks();
});

// The summary reads its window `pageSize` records at a time.
function readPagesOf(pageSize: number): void {
  jest
    .spyOn(
      WorkspaceNotificationSummaryServiceClass as unknown as {
        getWindowPageSize: () => number;
      },
      "getWindowPageSize",
    )
    .mockReturnValue(pageSize);
}

async function summaryLines(scenario: SummaryScenario): Promise<Array<string>> {
  return await summaryLinesOf(WorkspaceNotificationSummaryService, scenario);
}

function scenarioNamed(name: string): SummaryScenario {
  const scenario: SummaryScenario | undefined = SUMMARY_SCENARIOS.find(
    (candidate: SummaryScenario): boolean => {
      return candidate.name === name;
    },
  );

  if (!scenario) {
    throw new Error(`No summary is named "${name}".`);
  }

  return scenario;
}

function windowReadsOf(kind: WindowRead["kind"]): Array<WindowRead> {
  return world.windowReads.filter((read: WindowRead): boolean => {
    return read.kind === kind;
  });
}

const PAGE_SIZES: Array<[string, number | undefined]> = [
  ["at once", undefined],
  ["a record at a time", 1],
  ["two records at a time", 2],
  ["three records at a time", 3],
  ["five records at a time", 5],
];

describe.each(PAGE_SIZES)(
  "the month, read %s, summed up as it was before",
  (_how: string, pageSize: number | undefined) => {
    beforeEach(() => {
      if (pageSize) {
        readPagesOf(pageSize);
      }
    });

    test.each(SUMMARY_SCENARIOS)("$name", async (scenario: SummaryScenario) => {
      expect(BEFORE[scenario.name]).toBeDefined();
      expect(await summaryLines(scenario)).toEqual(BEFORE[scenario.name]);
    });
  },
);

describe("a summary reads its window a page at a time", () => {
  test("every read of the window has a LIMIT: none reads all of it", async () => {
    readPagesOf(2);

    for (const scenario of SUMMARY_SCENARIOS) {
      await summaryLines(scenario);
    }

    expect(world.windowReads.length).toBeGreaterThan(SUMMARY_SCENARIOS.length);

    for (const read of world.windowReads) {
      expect(read.how).toBe("findBy");
      // A page, and the records of the millisecond it ended in that were read already.
      expect(read.limit).toBeGreaterThanOrEqual(2);
      expect(read.limit).toBeLessThanOrEqual(2 + 3);
      expect(read.returned).toBeLessThanOrEqual(read.limit!);
    }
  });

  /*
   * Three incidents were created in one millisecond - two in one
   * microsecond, which a millisecond cannot tell apart. The page that ends
   * in that millisecond is followed by a read of the whole of it, which
   * leaves out the ones already read.
   */
  test("the next page starts in the millisecond the last one ended in", async () => {
    readPagesOf(2);

    await summaryLines(scenarioNamed("incidents, everything"));

    const ms: (iso: string) => Date = (iso: string): Date => {
      return new Date(new Date(iso).getTime() + 1);
    };

    expect(
      windowReadsOf("incident").map((read: WindowRead) => {
        return {
          before: read.before?.toISOString(),
          limit: read.limit,
          returned: read.returned,
        };
      }),
    ).toEqual([
      // INC-102 and INC-103, the same microsecond.
      { before: undefined, limit: 2, returned: 2 },
      // Their millisecond again: INC-101, then INC-104.
      {
        before: ms("2026-11-20T10:00:00.000Z").toISOString(),
        limit: 4,
        returned: 4,
      },
      // INC-104's millisecond on: INC-105 and INC-106.
      {
        before: ms("2026-11-18T08:30:00.000Z").toISOString(),
        limit: 3,
        returned: 3,
      },
      // INC-106's millisecond on: INC-107, and the window ends.
      {
        before: ms("2026-11-10T06:00:00.000Z").toISOString(),
        limit: 3,
        returned: 2,
      },
    ]);
  });

  test("a window that fits in a page is read once", async () => {
    await summaryLines(scenarioNamed("alerts, everything"));

    expect(windowReadsOf("alert")).toEqual([
      expect.objectContaining({
        how: "findBy",
        before: undefined,
        limit: 1000,
        returned: 5,
      }),
    ]);
  });

  test("what only a condition reads of a record is read only for one", async () => {
    const selectOf: (scenario: SummaryScenario) => Promise<JSONObject> = async (
      scenario: SummaryScenario,
    ): Promise<JSONObject> => {
      world.windowReads = [];
      await summaryLines(scenario);
      return world.windowReads[0]!.select;
    };

    const plain: JSONObject = await selectOf(
      scenarioNamed("incidents, everything"),
    );

    expect(Object.keys(plain).sort()).toEqual(
      [
        "_id",
        "createdAt",
        "currentIncidentState",
        "currentIncidentStateId",
        "declaredAt",
        "incidentNumber",
        "incidentNumberWithPrefix",
        "incidentSeverity",
        "title",
      ].sort(),
    );

    const labelled: JSONObject = await selectOf(
      scenarioNamed("incidents with a label, or on a monitor with a label"),
    );
    expect(labelled["labels"]).toEqual({ _id: true });
    expect(labelled["monitors"]).toEqual({ _id: true });
    expect(labelled["description"]).toBeUndefined();

    const onAMonitor: JSONObject = await selectOf(
      scenarioNamed("incidents on the Payments monitor"),
    );
    expect(onAMonitor["monitors"]).toEqual({ _id: true });
    expect(onAMonitor["labels"]).toBeUndefined();

    const described: JSONObject = await selectOf(
      scenarioNamed("incidents whose description mentions payments"),
    );
    expect(described["description"]).toBe(true);
    expect(described["labels"]).toBeUndefined();
    expect(described["monitors"]).toBeUndefined();

    const owned: JSONObject = await selectOf(
      scenarioNamed("incidents Ada owns"),
    );
    expect(owned["labels"]).toBeUndefined();
    expect(owned["monitors"]).toBeUndefined();

    const alerts: JSONObject = await selectOf(
      scenarioNamed("critical alerts, or alerts on a monitor with a label"),
    );
    expect(alerts["monitor"]).toEqual({ _id: true });
    expect(alerts["labels"]).toBeUndefined();

    const plainAlerts: JSONObject = await selectOf(
      scenarioNamed("alerts, everything"),
    );
    expect(plainAlerts["monitor"]).toBeUndefined();
    expect(plainAlerts["labels"]).toBeUndefined();
    expect(plainAlerts["description"]).toBeUndefined();

    const episodes: JSONObject = await selectOf(
      scenarioNamed("alert episodes with a label"),
    );
    expect(episodes["labels"]).toEqual({ _id: true });

    const plainEpisodes: JSONObject = await selectOf(
      scenarioNamed("incident episodes, everything"),
    );
    expect(plainEpisodes["labels"]).toBeUndefined();
    expect(plainEpisodes["description"]).toBeUndefined();
  });

  test("a monitor's labels are read once a summary, however many pages name it", async () => {
    readPagesOf(1);

    const scenario: SummaryScenario = scenarioNamed(
      "incidents with a label, or on a monitor with a label",
    );

    expect(await summaryLines(scenario)).toEqual(BEFORE[scenario.name]);

    const read: Array<string> = world.monitorLabelReads.flat();

    expect(read.length).toBe(new Set(read).size);
    expect(read.sort()).toEqual([CHECKOUT.id, PAYMENTS.id, SEARCH.id].sort());
  });

  test("timelines are read a page at a time, with one bind value for the page's ids", async () => {
    readPagesOf(2);

    await summaryLines(scenarioNamed("incidents, everything"));

    expect(world.timelineReads.length).toBe(4);

    for (const read of world.timelineReads as Array<TimelineRead>) {
      expect(read.ids.length).toBeGreaterThan(0);
      expect(read.ids.length).toBeLessThanOrEqual(2);
      expect(read.parameters).toBe(1);
      expect(read.sql).toContain("ANY(CAST(");
    }

    expect(
      world.timelineReads
        .flatMap((read: TimelineRead) => {
          return read.ids;
        })
        .sort(),
    ).toEqual(
      [101, 102, 103, 104, 105, 106, 107].map((n: number): string => {
        return idOf(n);
      }),
    );
  });

  test("owners and linked resources are read for a page's records with the page", async () => {
    readPagesOf(2);

    await summaryLines(scenarioNamed("incidents Ada owns"));

    expect(world.ownerReads.length).toBe(4);

    for (const ids of world.ownerReads) {
      expect(ids.length).toBeLessThanOrEqual(2);
    }

    expect(world.resourceReads.length).toBeGreaterThan(0);

    for (const ids of world.resourceReads) {
      expect(ids.length).toBeLessThanOrEqual(2);
    }
  });
});

/*
 * A month of `count` records of one kind, a minute apart, newest first by
 * number: every third resolved, every third acknowledged, the rest open;
 * critical, major and minor in turn.
 */
function manyRecords(
  count: number,
  firstNumber: number,
  isIncident: boolean,
): { records: Array<WorldRecord>; timeline: Array<WorldTimelineRow> } {
  const states: typeof INCIDENT_STATE_IDS = isIncident
    ? INCIDENT_STATE_IDS
    : ALERT_STATE_IDS;
  const records: Array<WorldRecord> = [];
  const timeline: Array<WorldTimelineRow> = [];
  const newest: number = micros("2026-11-30T00:00:00.000Z");
  const severities: Array<Named> = [CRITICAL, MAJOR, MINOR];

  for (let index: number = 0; index < count; index++) {
    const createdAtMicros: number = newest - index * 60 * 1000 * 1000;
    const createdAt: Date = new Date(createdAtMicros / 1000);
    const id: string = idOf(firstNumber + index);
    const stateId: ObjectID =
      index % 3 === 0
        ? states.resolved
        : index % 3 === 1
          ? states.acknowledged
          : states.created;

    records.push({
      id: id,
      createdAtMicros: createdAtMicros,
      title: `Record ${firstNumber + index}`,
      number: firstNumber + index,
      severity: severities[index % 3],
      stateId: stateId,
      resolvedAt:
        index % 3 === 0
          ? new Date(createdAt.getTime() + 30 * 60 * 1000)
          : undefined,
      monitors: [[CHECKOUT, PAYMENTS, SEARCH][index % 3]!],
    });

    timeline.push({ recordId: id, stateId: states.created, at: createdAt });

    if (index % 3 !== 2) {
      timeline.push({
        recordId: id,
        stateId: states.acknowledged,
        at: new Date(createdAt.getTime() + 5 * 60 * 1000),
        byName: "Ada Lovelace",
      });
    }

    if (index % 3 === 0) {
      timeline.push({
        recordId: id,
        stateId: states.resolved,
        at: new Date(createdAt.getTime() + 30 * 60 * 1000),
        byName: "Bo Diddley",
      });
    }
  }

  return { records, timeline };
}

function listLinesOf(lines: Array<string>): Array<string> {
  return lines.filter((line: string): boolean => {
    return line.startsWith("**[");
  });
}

describe("a summary lists the 50 newest records, then says how many more there were", () => {
  const listOnly: Array<WorkspaceNotificationSummaryItem> = [
    WorkspaceNotificationSummaryItem.ListWithLinks,
  ];

  test("50 records are listed, every one", async () => {
    const many: ReturnType<typeof manyRecords> = manyRecords(50, 5000, false);
    world.alerts = many.records;
    world.alertTimeline = many.timeline;

    const lines: Array<string> = await summaryLines({
      name: "50 alerts",
      type: WorkspaceNotificationSummaryType.Alert,
      items: listOnly,
    });

    expect(SUMMARY_LIST_LIMIT).toBe(50);
    expect(lines[0]).toBe("---");
    expect(listLinesOf(lines)).toHaveLength(50);
    expect(lines).toHaveLength(51);
  });

  test("of 51, the 50 newest are listed, and a line links to the rest", async () => {
    const many: ReturnType<typeof manyRecords> = manyRecords(51, 5000, false);
    world.alerts = many.records;
    world.alertTimeline = many.timeline;

    const lines: Array<string> = await summaryLines({
      name: "51 alerts",
      type: WorkspaceNotificationSummaryType.Alert,
      items: listOnly,
    });

    const listed: Array<string> = listLinesOf(lines);

    expect(listed).toHaveLength(50);
    expect(listed[0]).toContain("ALR-5000 — Record 5000");
    expect(listed[49]).toContain("ALR-5049 — Record 5049");
    expect(lines.join("\n")).not.toContain("ALR-5050");
    expect(lines[lines.length - 1]).toBe(
      `_And 1 more alert in this period._  [View all alerts](${DASHBOARD_URL}/${PROJECT_ID.toString()}/alerts)`,
    );
  });

  test("the counts, breakdowns and means are of every record, not only the listed ones", async () => {
    readPagesOf(7);

    const many: ReturnType<typeof manyRecords> = manyRecords(120, 5000, true);
    world.incidents = many.records;
    world.incidentTimeline = many.timeline;

    const lines: Array<string> = await summaryLines({
      name: "120 incidents",
      type: WorkspaceNotificationSummaryType.Incident,
    });

    expect(lines.slice(0, 7)).toEqual([
      "**Total:** 120 incidents  ·  **Open:** 80  ·  **Resolved:** 40",
      "**By Severity:**  Critical: **40**  ·  Major: **40**  ·  Minor: **40**",
      "**By State:**  Resolved: **40**  ·  Acknowledged: **40**  ·  Created: **40**",
      "**MTTA (Mean Time to Acknowledge):**  **5m**  _(80 acknowledged)_",
      "**MTTR (Mean Time to Resolve):**  **30m**  _(40 resolved)_",
      "**Resources Affected (3):**  Checkout API, Payments, Search",
      "---",
    ]);
    expect(listLinesOf(lines)).toHaveLength(50);
    expect(lines).toHaveLength(7 + 50 + 1);
    expect(lines[lines.length - 1]).toBe(
      `_And 70 more incidents in this period._  [View all incidents](${DASHBOARD_URL}/${PROJECT_ID.toString()}/incidents)`,
    );
  });

  test("the line counts only the records the summary's conditions keep", async () => {
    readPagesOf(9);

    const many: ReturnType<typeof manyRecords> = manyRecords(200, 5000, false);
    world.alerts = many.records;
    world.alertTimeline = many.timeline;

    const lines: Array<string> = await summaryLines({
      name: "critical alerts of 200",
      type: WorkspaceNotificationSummaryType.Alert,
      items: [
        WorkspaceNotificationSummaryItem.TotalCount,
        WorkspaceNotificationSummaryItem.ListWithLinks,
      ],
      filters: [
        {
          checkOn: NotificationRuleConditionCheckOn.AlertSeverity,
          conditionType: ConditionType.ContainsAny,
          value: [CRITICAL.id],
        },
      ],
    });

    // 67 of the 200 are critical: every third, from the newest.
    expect(lines[0]).toBe(
      "**Total:** 67 alerts  ·  **Open:** 0  ·  **Resolved:** 67",
    );
    expect(listLinesOf(lines)).toHaveLength(50);
    expect(listLinesOf(lines)[1]).toContain("ALR-5003 — Record 5003");
    expect(lines[lines.length - 1]).toBe(
      `_And 17 more alerts in this period._  [View all alerts](${DASHBOARD_URL}/${PROJECT_ID.toString()}/alerts)`,
    );
  });

  test("an incident episode's and an alert episode's list say so too, linking to their own lists", async () => {
    const incidentEpisodes: ReturnType<typeof manyRecords> = manyRecords(
      52,
      6000,
      true,
    );
    const alertEpisodes: ReturnType<typeof manyRecords> = manyRecords(
      60,
      7000,
      false,
    );
    world.incidentEpisodes = incidentEpisodes.records;
    world.alertEpisodes = alertEpisodes.records;

    const incidentLines: Array<string> = await summaryLines({
      name: "52 incident episodes",
      type: WorkspaceNotificationSummaryType.IncidentEpisode,
      items: listOnly,
    });

    expect(listLinesOf(incidentLines)).toHaveLength(50);
    expect(incidentLines[incidentLines.length - 1]).toBe(
      `_And 2 more incident episodes in this period._  [View all incident episodes](${DASHBOARD_URL}/${PROJECT_ID.toString()}/incidents/episodes)`,
    );

    const alertLines: Array<string> = await summaryLines({
      name: "60 alert episodes",
      type: WorkspaceNotificationSummaryType.AlertEpisode,
      items: listOnly,
    });

    expect(listLinesOf(alertLines)).toHaveLength(50);
    expect(alertLines[alertLines.length - 1]).toBe(
      `_And 10 more alert episodes in this period._  [View all alert episodes](${DASHBOARD_URL}/${PROJECT_ID.toString()}/alerts/episodes)`,
    );
  });

  test("a summary without the list says nothing of it", async () => {
    const many: ReturnType<typeof manyRecords> = manyRecords(80, 5000, false);
    world.alerts = many.records;
    world.alertTimeline = many.timeline;

    const lines: Array<string> = await summaryLines({
      name: "80 alerts, counted",
      type: WorkspaceNotificationSummaryType.Alert,
      items: [WorkspaceNotificationSummaryItem.TotalCount],
    });

    expect(lines).toEqual([
      "**Total:** 80 alerts  ·  **Open:** 53  ·  **Resolved:** 27",
    ]);
  });
});

describe("a summary of 100,000 alerts", () => {
  /*
   * 100,000 alerts over three days, four created in each millisecond (two
   * of them in the same microsecond), on twenty monitors; two in three
   * acknowledged five minutes in, one in three resolved half an hour in.
   */
  function hundredThousandAlerts(): void {
    const monitors: Array<Named> = [];

    for (let index: number = 0; index < 20; index++) {
      monitors.push({ id: idOf(800000 + index), name: `Monitor ${index}` });
    }

    const alerts: Array<WorldRecord> = [];
    const timeline: Array<WorldTimelineRow> = [];
    const newest: number = micros("2026-11-29T00:00:00.000Z");
    const severities: Array<Named> = [CRITICAL, MAJOR, MINOR];
    const offsets: Array<number> = [0, 0, 250, 999];

    for (let index: number = 0; index < 100000; index++) {
      const createdAtMicros: number =
        newest - Math.floor(index / 4) * 10 * 1000 * 1000 + offsets[index % 4]!;
      const createdAt: Date = new Date(Math.floor(createdAtMicros / 1000));
      const id: string = idOf(1000000 + index);
      const stateId: ObjectID =
        index % 3 === 0
          ? ALERT_STATE_IDS.resolved
          : index % 3 === 1
            ? ALERT_STATE_IDS.acknowledged
            : ALERT_STATE_IDS.created;

      alerts.push({
        id: id,
        createdAtMicros: createdAtMicros,
        title: `Alert ${index}`,
        number: 1000000 + index,
        severity: severities[index % 3],
        stateId: stateId,
        monitors: [monitors[index % 20]!],
      });

      timeline.push({
        recordId: id,
        stateId: ALERT_STATE_IDS.created,
        at: createdAt,
      });

      if (index % 3 !== 2) {
        timeline.push({
          recordId: id,
          stateId: ALERT_STATE_IDS.acknowledged,
          at: new Date(createdAt.getTime() + 5 * 60 * 1000),
          byName: "Ada Lovelace",
        });
      }

      if (index % 3 === 0) {
        timeline.push({
          recordId: id,
          stateId: ALERT_STATE_IDS.resolved,
          at: new Date(createdAt.getTime() + 30 * 60 * 1000),
          byName: "Bo Diddley",
        });
      }
    }

    world.alerts = alerts;
    world.alertTimeline = timeline;
  }

  test("is read a page at a time, says every number, and is two Slack messages, not 2,000", async () => {
    hundredThousandAlerts();

    const lines: Array<string> = await summaryLines({
      name: "100,000 alerts",
      type: WorkspaceNotificationSummaryType.Alert,
    });

    /*
     * Newest first: in each millisecond, the alert a microsecond later
     * first, then the two of the same microsecond by id.
     */
    expect(lines.slice(0, 7)).toEqual([
      "**Total:** 100000 alerts  ·  **Open:** 66666  ·  **Resolved:** 33334",
      // In the order first seen: Alert 3, Alert 2, Alert 0, Alert 1.
      "**By Severity:**  Critical: **33334**  ·  Minor: **33333**  ·  Major: **33333**",
      "**By State:**  Resolved: **33334**  ·  Created: **33333**  ·  Acknowledged: **33333**",
      "**MTTA (Mean Time to Acknowledge):**  **5m**  _(66667 acknowledged)_",
      "**MTTR (Mean Time to Resolve):**  **30m**  _(33334 resolved)_",
      expect.stringMatching(
        /^\*\*Resources Affected \(20\):\*\* {2}Monitor 3, /,
      ),
      "---",
    ]);

    const listed: Array<string> = listLinesOf(lines);

    expect(listed).toHaveLength(50);
    expect(listed[0]).toContain("ALR-1000003 — Alert 3");
    expect(listed[1]).toContain("ALR-1000002 — Alert 2");
    expect(listed[2]).toContain("ALR-1000000 — Alert 0");
    expect(listed[3]).toContain("ALR-1000001 — Alert 1");
    expect(lines[lines.length - 1]).toBe(
      `_And 99950 more alerts in this period._  [View all alerts](${DASHBOARD_URL}/${PROJECT_ID.toString()}/alerts)`,
    );

    /*
     * 58 blocks, and the summary's own header and footer: two Slack
     * messages of at most 50 blocks. It was 100,000 blocks - 2,000
     * messages in every channel.
     */
    expect(lines).toHaveLength(58);

    // Every read of the window is a page, and every page is read once.
    const reads: Array<WindowRead> = windowReadsOf("alert");

    expect(reads.length).toBeGreaterThanOrEqual(100);
    expect(reads.length).toBeLessThanOrEqual(101);

    for (const read of reads) {
      expect(read.how).toBe("findBy");
      expect(read.limit).toBeLessThanOrEqual(1000 + 4);
      expect(read.returned).toBeLessThanOrEqual(1000 + 4);
    }

    // A page's timelines and resources, a page's ids at a time: each alert's once.
    expect(world.timelineReads).toHaveLength(100);

    for (const read of world.timelineReads) {
      expect(read.ids.length).toBeLessThanOrEqual(1000);
      expect(read.parameters).toBe(1);
    }

    const timelineIds: Array<string> = world.timelineReads.flatMap(
      (read: TimelineRead) => {
        return read.ids;
      },
    );

    expect(timelineIds).toHaveLength(100000);
    expect(new Set(timelineIds).size).toBe(100000);

    expect(world.resourceReads.length).toBeGreaterThan(0);

    for (const ids of world.resourceReads) {
      expect(ids.length).toBeLessThanOrEqual(1000);
    }
  }, 120000);
});
