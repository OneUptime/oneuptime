"use strict";

/** What people make on the release before an update: everything compare() looks for on the next one. */

const crypto = require("crypto");
const { described, plain, until } = require("./Client");

const MINUTE = 60 * 1000;

const later = (minutes) => {
  return new Date(Date.now() + minutes * MINUTE).toISOString();
};

/*
 * A monitor's criteria, as the dashboard writes them: `down` when any of the
 * filters `down` applies, else up when all of `up` do. Being down opens an
 * incident, "<name> is offline", that pages the on-call `policies`, unless
 * those are not given.
 */
const stepsOf = ({ name, up, down, defaults, policies, asks = {} }) => {
  const one = (text, monitorStatusId, filterCondition, filters, incidents) => {
    return {
      _type: "MonitorCriteriaInstance",
      value: {
        id: crypto.randomUUID(),
        name: text,
        description: text,
        monitorStatusId,
        filterCondition,
        filters,
        incidents,
        alerts: [],
        createAlerts: false,
        createIncidents: incidents.length > 0,
        changeMonitorStatus: true,
      },
    };
  };
  const incident = {
    id: crypto.randomUUID(),
    title: `${name} is offline`,
    description: `${name} is offline.`,
    incidentSeverityId: defaults.severity,
    autoResolveIncident: true,
    onCallPolicyIds: policies,
  };

  return {
    _type: "MonitorSteps",
    value: {
      defaultMonitorStatusId: defaults.operational,
      monitorStepsInstanceArray: [
        {
          _type: "MonitorStep",
          value: Object.assign(
            {
              id: crypto.randomUUID(),
              monitorCriteria: {
                _type: "MonitorCriteria",
                value: {
                  monitorCriteriaInstanceArray: [
                    one(
                      `${name} is offline`,
                      defaults.offline,
                      "Any",
                      down,
                      policies ? [incident] : [],
                    ),
                    one(
                      `${name} is online`,
                      defaults.operational,
                      "All",
                      up,
                      [],
                    ),
                  ],
                },
              },
            },
            asks,
          ),
        },
      ],
    },
  };
};

// The ids of the project's own statuses, states and severities, which OneUptime makes with it.
const readDefaults = async (ann) => {
  const first = async (path, isIt, column) => {
    const row = await until(`${path} of the new project`, 120, async () => {
      const rows = await ann.list(path, ["_id", ...(column ? [column] : [])]);
      return rows.find(isIt);
    });

    return plain(row._id);
  };
  const having = (column) => {
    return [
      (row) => {
        return row[column];
      },
      column,
    ];
  };

  return {
    operational: await first(
      "/api/monitor-status",
      ...having("isOperationalState"),
    ),
    offline: await first("/api/monitor-status", ...having("isOfflineState")),
    acknowledged: await first(
      "/api/incident-state",
      ...having("isAcknowledgedState"),
    ),
    severity: await first("/api/incident-severity", () => {
      return true;
    }),
  };
};

const signUp = async (person, who, setupToken) => {
  const signedUp = await person.signUp(who, setupToken);
  if (signedUp.status !== 200) {
    throw new Error(`${who.name} could not sign up: ${described(signedUp)}`);
  }
};

// Has the server send its mail through the post office, which its first person may change.
const setUpMail = (ann, { address, port, username, password }) => {
  return ann.call(
    "PUT",
    "/api/global-config/00000000-0000-0000-0000-000000000000",
    {
      data: {
        emailServerType: "Custom SMTP",
        smtpHost: { _type: "Hostname", value: address },
        smtpPort: { _type: "Port", value: port },
        smtpUsername: username,
        smtpPassword: password,
        smtpFromEmail: { _type: "Email", value: "oneuptime@example.com" },
        smtpFromName: "OneUptime",
        isSMTPSecure: false,
      },
    },
  );
};

/** Who is paged, and in what order. */
const makeOnCall = async (ann, annId) => {
  await until("Ann's own notification rules", 120, async () => {
    const rules = await ann.list("/api/user-notification-rule", [
      "_id",
      "userEmailId",
    ]);
    return rules.some(({ userEmailId }) => {
      return userEmailId;
    });
  });
  const policy = await ann.create("/api/on-call-duty-policy", {
    name: "Primary",
    description: "Whoever looks first",
  });
  const rule = await ann.create("/api/on-call-duty-policy-escalation-rule", {
    onCallDutyPolicyId: policy,
    name: "First",
    order: 1,
    escalateAfterInMinutes: 30,
  });
  await ann.create("/api/on-call-duty-policy-escalation-rule-user", {
    onCallDutyPolicyId: policy,
    onCallDutyPolicyEscalationRuleId: rule,
    userId: annId,
  });

  const schedule = await ann.create("/api/on-call-duty-policy-schedule", {
    name: "Weeks",
    description: "One after the other",
    timezone: "Europe/Berlin",
  });
  const layer = await ann.create("/api/on-call-duty-schedule-layer", {
    onCallDutyPolicyScheduleId: schedule,
    name: "Everybody",
    order: 1,
    startsAt: later(-60 * 24),
    handOffTime: later(60 * 24 * 6),
    rotation: {
      _type: "Recurring",
      value: {
        intervalType: "Week",
        intervalCount: { _type: "PositiveNumber", value: 1 },
      },
    },
  });
  await ann.create("/api/on-call-duty-schedule-layer-user", {
    onCallDutyPolicyScheduleId: schedule,
    onCallDutyPolicyScheduleLayerId: layer,
    userId: annId,
    order: 1,
  });

  return policy;
};

/*
 * A heartbeat that opens an incident and pages Ann once it was silent for a
 * minute. It may do so from its first beat on, so that nothing is open before.
 */
const makeHeartbeat = async (ann, { defaults, policy }) => {
  const name = "Nightly job";
  const steps = (policies) => {
    const filter = (filterType) => {
      return [{ checkOn: "Incoming Request", filterType, value: 1 }];
    };
    return stepsOf({
      name,
      up: filter("Recieved In Minutes"),
      down: filter("Not Recieved In Minutes"),
      defaults,
      policies,
    });
  };
  const id = await ann.create("/api/monitor", {
    name,
    monitorType: "Incoming Request",
    monitorSteps: steps(),
  });
  const [{ incomingRequestSecretKey }] = await ann.list(
    "/api/monitor",
    ["_id", "incomingRequestSecretKey"],
    { _id: id },
  );
  const heartbeat = { id, name, key: plain(incomingRequestSecretKey) };
  await until("the first heartbeat", 180, async () => {
    return beat(ann, heartbeat);
  });
  await ann.call("PUT", `/api/monitor/${id}`, {
    data: { monitorSteps: steps([policy]) },
  });

  return heartbeat;
};

// Sends a heartbeat, and says when the last one that counted was taken.
const beat = async (person, { id, key }) => {
  await person.server.request(`/heartbeat/${key}`, {
    method: "POST",
    body: {},
  });
  const [{ incomingMonitorRequest }] = await person.list(
    "/api/monitor",
    ["_id", "incomingMonitorRequest"],
    { _id: id },
  );

  return (
    incomingMonitorRequest &&
    plain(incomingMonitorRequest.incomingRequestReceivedAt)
  );
};

/** A website that a probe asks each minute, as an API that wants a key, with one of the project's secrets. */
const makeWebsite = async (ann, { defaults, address, key }) => {
  const id = await ann.create("/api/monitor", {
    name: "Shop front",
    monitorType: "API",
    monitoringInterval: "* * * * *",
    monitorSteps: stepsOf({
      name: "Shop front",
      up: [
        { checkOn: "Response Status Code", filterType: "Equal To", value: 200 },
      ],
      down: [{ checkOn: "Is Online", filterType: "False" }],
      defaults,
      asks: {
        monitorDestination: { _type: "URL", value: address },
        requestType: "GET",
        requestHeaders: { "x-shop-key": "{{monitorSecrets.ShopKey}}" },
      },
    }),
  });
  await ann.create("/api/monitor-secret", {
    name: "ShopKey",
    description: "Lets the probe in",
    secretValue: key,
    monitors: [{ _id: id }],
  });
};

/** A public status page of two parts, with a reader, news and a past incident on it. */
const makeStatusPage = async (ann, { defaults, policy }) => {
  const label = await ann.create("/api/label", {
    name: "tier-1",
    description: "Most important",
    color: { _type: "Color", value: "#ff0000" },
  });
  const checkout = await ann.create("/api/monitor", {
    name: "Checkout",
    description: "Where people pay",
    monitorType: "Manual",
    labels: [{ _id: label }],
  });
  const search = await ann.create("/api/monitor", {
    name: "Search",
    monitorType: "Manual",
  });
  const page = await ann.create("/api/status-page", {
    name: "Shop status",
    pageTitle: "Shop status",
    pageDescription: "How the shop is",
    isPublicStatusPage: true,
    enableEmailSubscribers: true,
  });
  for (const [index, monitorId] of [checkout, search].entries()) {
    await ann.create("/api/status-page-resource", {
      statusPageId: page,
      monitorId,
      displayName: ["Checkout", "Search"][index],
      order: index + 1,
      showStatusHistoryChart: true,
      showCurrentStatus: true,
    });
  }
  await ann.create("/api/status-page-subscriber", {
    statusPageId: page,
    subscriberEmail: { _type: "Email", value: "reader@example.com" },
    isSubscriptionConfirmed: true,
    sendYouHaveSubscribedMessage: false,
  });
  await ann.create("/api/status-page-announcement", {
    title: "A new address",
    description: "We **moved**.",
    statusPages: [{ _id: page }],
    showAnnouncementAt: later(-60),
    endAnnouncementAt: later(60 * 24),
  });
  await ann.create("/api/scheduled-maintenance", {
    title: "A new disk",
    description: "We **change** a disk.",
    startsAt: later(60 * 24 * 3),
    endsAt: later(60 * 24 * 3 + 90),
    monitors: [{ _id: search }],
    statusPages: [{ _id: page }],
    isVisibleOnStatusPage: true,
  });
  await ann.create("/api/service-level-objective", {
    name: "People can pay",
    sliType: "Monitor Uptime",
    targetPercentage: 99.9,
    windowType: "Rolling",
    windowDays: 30,
    monitors: [{ _id: checkout }],
  });

  const incident = await ann.create("/api/incident", {
    title: "The database is down",
    description: "It is **down**.",
    rootCause: "The disk was full.",
    incidentSeverityId: defaults.severity,
    changeMonitorStatusToId: defaults.offline,
    monitors: [{ _id: checkout }],
    labels: [{ _id: label }],
    onCallDutyPolicies: [{ _id: policy }],
  });
  await ann.create("/api/incident-internal-note", {
    incidentId: incident,
    note: "The **disk** is full.",
  });
  await ann.create("/api/incident-public-note", {
    incidentId: incident,
    note: "We know the cause.",
  });
  await ann.create("/api/incident-state-timeline", {
    incidentId: incident,
    incidentStateId: defaults.acknowledged,
  });

  return page;
};

/** An API key that reads the project, and a key to send telemetry with. */
const makeKeys = async (ann) => {
  const made = await ann.call("POST", "/api/api-key", {
    data: {
      projectId: ann.projectId,
      name: "robot",
      description: "Reads",
      expiresAt: "2099-01-01T00:00:00.000Z",
    },
  });
  const robot = made.data || made;
  await ann.create("/api/api-key-permission", {
    apiKeyId: plain(robot._id),
    permission: "ProjectOwner",
    isBlockPermission: false,
  });
  const ingestion = await ann.create("/api/telemetry-ingestion-key", {
    name: "collector",
    description: "Sends logs",
  });
  const [{ secretKey }] = await ann.list(
    "/api/telemetry-ingestion-key",
    ["_id", "secretKey"],
    { _id: ingestion },
  );

  return { apiKey: plain(robot.apiKey), ingestionKey: plain(secretKey) };
};

// Sends ten lines of log that begin with `word`, as an OpenTelemetry Collector does.
const sendLogs = async (person, ingestionKey, word) => {
  const now = Date.now();
  const sent = await person.server.request("/otlp/v1/logs", {
    method: "POST",
    headers: { "x-oneuptime-token": ingestionKey },
    body: {
      resourceLogs: [
        {
          resource: {
            attributes: [
              { key: "service.name", value: { stringValue: "checkout" } },
            ],
          },
          scopeLogs: [
            {
              logRecords: Array.from({ length: 10 }, (_none, index) => {
                return {
                  timeUnixNano: `${now - index * 1000}000000`,
                  severityNumber: 9,
                  severityText: "INFO",
                  body: { stringValue: `${word} ${index}` },
                };
              }),
            },
          ],
        },
      ],
    },
  });
  if (sent.status !== 200) {
    throw new Error(`the logs were not taken: ${described(sent)}`);
  }
};

const areLogsRead = async (person, word) => {
  const { data } = await person.call(
    "POST",
    "/api/logs/get-list?skip=0&limit=100",
    {
      query: { projectId: person.projectId },
      select: { body: true },
      sort: {},
    },
  );
  const read = data.filter(({ body }) => {
    return String(body).startsWith(`${word} `);
  });

  return read.length === 10;
};

module.exports = {
  areLogsRead,
  beat,
  makeHeartbeat,
  makeKeys,
  makeOnCall,
  makeStatusPage,
  makeWebsite,
  readDefaults,
  sendLogs,
  setUpMail,
  signUp,
  stepsOf,
};
