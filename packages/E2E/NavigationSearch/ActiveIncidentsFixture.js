import React from "react";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Project from "Common/Models/DatabaseModels/Project";
import Color from "Common/Types/Color";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import PermissionUtil from "Common/UI/Utils/Permission";
import ActiveIncidents from "../../App/FeatureSet/Dashboard/src/Pages/Global/ActiveIncidents";

/*
 * The list a line of the bell opens, under the header, with ?bell=yours: the
 * production Active Incidents page (Pages/Global/ActiveIncidents), over the
 * incidents the bell counted. Five that nobody has acknowledged - three wait
 * for the reader, one of them with no owner, and two for others - and one
 * that somebody has, in two projects. Its reads are answered here, by the
 * same query the server is sent (HeaderBell.spec.ts).
 */

const LIST_PATH = "/incident/active/get-list";
const COUNT_PATH = "/incident/active/count";

function uuid(index) {
  return `50000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

function record(ModelType, id, fields) {
  const item = new ModelType();
  item._id = id;
  item.id = new ObjectID(id);

  for (const [key, value] of Object.entries(fields)) {
    item[key] = value;
  }

  return item;
}

const CREATED = record(IncidentState, uuid(1), {
  name: "Identified",
  color: new Color("#dc2626"),
  isCreatedState: true,
});
const ACKNOWLEDGED = record(IncidentState, uuid(2), {
  name: "Acknowledged",
  color: new Color("#d97706"),
});

const CRITICAL = record(IncidentSeverity, uuid(3), {
  name: "Critical Incident",
  color: new Color("#b91c1c"),
});
const MINOR = record(IncidentSeverity, uuid(4), {
  name: "Minor Incident",
  color: new Color("#eab308"),
});

const STORE = record(Project, "00000000-0000-4000-8000-000000000001", {
  name: "Acme Commerce Production",
});
const PAYMENTS = record(Project, "00000000-0000-4000-8000-000000000017", {
  name: "Acme Payments",
});

function incident(number, project, title, about) {
  return {
    waitingFor: about.waitingFor,
    record: record(Incident, uuid(number), {
      title: title,
      incidentNumber: number,
      incidentNumberWithPrefix: `INC-${number}`,
      project: project,
      projectId: new ObjectID(project._id),
      currentIncidentState: about.waitingFor ? CREATED : ACKNOWLEDGED,
      incidentSeverity: about.severity,
      declaredAt: new Date(Date.now() - about.minutesAgo * 60 * 1000),
      monitors: [],
      labels: [],
    }),
  };
}

const INCIDENTS = [
  incident(214, STORE, "Checkout fails for customers in Europe", {
    waitingFor: "me",
    severity: CRITICAL,
    minutesAgo: 4,
  }),
  incident(88, PAYMENTS, "Card payments are declined at random", {
    waitingFor: "me",
    severity: CRITICAL,
    minutesAgo: 11,
  }),
  incident(213, STORE, "Search returns no products", {
    waitingFor: "me",
    severity: MINOR,
    minutesAgo: 26,
  }),
  incident(87, PAYMENTS, "Refunds take longer than a day to arrive", {
    waitingFor: "others",
    severity: MINOR,
    minutesAgo: 42,
  }),
  incident(212, STORE, "Warehouse sync is four hours behind", {
    waitingFor: "others",
    severity: MINOR,
    minutesAgo: 95,
  }),
  incident(211, STORE, "Product pages load slowly", {
    severity: MINOR,
    minutesAgo: 180,
  }),
];

function matching(query) {
  return INCIDENTS.filter((each) => {
    if (query.waitingFor) {
      return each.waitingFor === query.waitingFor;
    }

    if (
      query.currentIncidentState &&
      query.currentIncidentState.isCreatedState
    ) {
      return Boolean(each.waitingFor);
    }

    return true;
  }).map((each) => {
    return each.record;
  });
}

function isSentTo(options, path) {
  const url =
    options.requestOptions && options.requestOptions.overrideRequestUrl;
  return Boolean(url) && url.toString().endsWith(path);
}

// The page's list, or null when something else is read.
export function answerActiveIncidentsList(options) {
  if (!isSentTo(options, LIST_PATH)) {
    return null;
  }

  const data = matching(options.query || {});
  return { data: data, count: data.length, skip: 0, limit: options.limit };
}

// How many a view of it holds, or null when something else is counted.
export function answerActiveIncidentsCount(options) {
  return isSentTo(options, COUNT_PATH)
    ? matching(options.query || {}).length
    : null;
}

// The reader is a member of the project, who may read its incidents.
export function installActiveIncidentsFixture() {
  PermissionUtil.getAllPermissions = () => {
    return [Permission.ProjectMember];
  };
  PermissionUtil.getProjectPermissions = () => {
    return null;
  };
}

export function isActiveIncidentsPath(pathname) {
  return pathname.endsWith("/active-incidents");
}

export function ActiveIncidentsFixture() {
  return <ActiveIncidents projects={[STORE, PAYMENTS]} />;
}
