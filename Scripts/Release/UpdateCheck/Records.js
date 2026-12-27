"use strict";

/** The records of a project, read as the dashboard reads them, before an update and after it. */

const { plain } = require("./Client");

// Every kind of record prepare() makes, or OneUptime with them, and the columns an update leaves as they are.
const KINDS = {
  "/api/project": ["name", "createdAt"],
  "/api/team": ["name", "createdAt"],
  "/api/team-member": ["userId", "teamId", "hasAcceptedInvitation"],
  "/api/label": ["name", "description", "color"],
  "/api/monitor": [
    "name",
    "description",
    "monitorType",
    "monitorSteps",
    "monitoringInterval",
    "createdAt",
  ],
  "/api/monitor-probe": ["monitorId", "probeId", "isEnabled"],
  "/api/monitor-secret": ["name", "description", "createdAt"],
  "/api/monitor-status": ["name", "priority"],
  "/api/status-page": [
    "name",
    "pageTitle",
    "pageDescription",
    "isPublicStatusPage",
    "createdAt",
  ],
  "/api/status-page-resource": [
    "statusPageId",
    "monitorId",
    "displayName",
    "order",
  ],
  "/api/status-page-subscriber": [
    "statusPageId",
    "subscriberEmail",
    "isSubscriptionConfirmed",
    "isUnsubscribed",
  ],
  "/api/status-page-announcement": [
    "title",
    "description",
    "showAnnouncementAt",
  ],
  "/api/incident": [
    "title",
    "description",
    "incidentSeverityId",
    "incidentNumber",
    "createdAt",
  ],
  "/api/incident-public-note": ["incidentId", "note", "postedAt", "createdAt"],
  "/api/incident-internal-note": ["incidentId", "note", "createdAt"],
  "/api/incident-state-timeline": [
    "incidentId",
    "incidentStateId",
    "startsAt",
    "createdAt",
  ],
  "/api/incident-severity": ["name", "order"],
  "/api/incident-state": ["name", "order"],
  "/api/scheduled-maintenance": ["title", "description", "startsAt", "endsAt"],
  "/api/on-call-duty-policy": ["name", "description"],
  "/api/on-call-duty-policy-escalation-rule": [
    "name",
    "order",
    "escalateAfterInMinutes",
    "onCallDutyPolicyId",
  ],
  "/api/on-call-duty-policy-escalation-rule-user": [
    "userId",
    "onCallDutyPolicyEscalationRuleId",
  ],
  "/api/on-call-duty-policy-schedule": ["name", "description", "timezone"],
  "/api/on-call-duty-schedule-layer": [
    "name",
    "order",
    "startsAt",
    "handOffTime",
    "rotation",
    "restrictionTimes",
  ],
  "/api/on-call-duty-schedule-layer-user": ["userId", "order"],
  "/api/user-email": ["email", "isVerified"],
  "/api/user-notification-rule": [
    "ruleType",
    "notifyAfterMinutes",
    "userEmailId",
  ],
  "/api/telemetry-ingestion-key": ["name", "secretKey"],
  "/api/api-key": ["name", "description", "expiresAt"],
  "/api/api-key-permission": ["apiKeyId", "permission"],
  "/api/service-level-objective": ["name", "targetPercentage", "windowDays"],
  "/api/dashboard": ["name", "description", "dashboardViewConfig"],
};

// A value as text that is the same whatever order an object's fields come in.
const textOf = (value) => {
  return (
    JSON.stringify(value, (_key, part) => {
      return part && typeof part === "object" && !Array.isArray(part)
        ? Object.fromEntries(
            Object.entries(part).sort(([left], [right]) => {
              return left < right ? -1 : 1;
            }),
          )
        : part;
    }) || "null"
  );
};

// All of them, as { <path>: { <id>: { <column>: <its value as text> } } }.
const readRecords = async (person) => {
  const records = {};
  for (const [path, columns] of Object.entries(KINDS)) {
    records[path] = {};
    for (const row of await person.list(path, ["_id", ...columns])) {
      records[path][plain(row._id)] = Object.fromEntries(
        columns.map((column) => {
          return [column, textOf(row[column])];
        }),
      );
    }
  }

  return records;
};

// What of `before` is gone or another in `now`, a line each. New records are no difference.
const differencesOf = (before, now) => {
  const differences = [];
  for (const [path, rows] of Object.entries(before)) {
    for (const [id, row] of Object.entries(rows)) {
      const found = now[path][id];
      if (!found) {
        differences.push(`${path} ${id} is gone: ${textOf(row)}`);
        continue;
      }
      for (const [column, value] of Object.entries(row)) {
        if (found[column] !== value) {
          differences.push(
            `${path} ${id}: ${column} was ${value} and is ${found[column]}`,
          );
        }
      }
    }
  }

  return differences;
};

module.exports = { differencesOf, readRecords };
