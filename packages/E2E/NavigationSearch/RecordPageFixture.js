import React, { useState } from "react";
import { Route as PageRoute, Routes, useParams } from "react-router-dom";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { Green, Red, Yellow } from "Common/Types/BrandColors";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import {
  getEmptyProjectProductsAnswer,
  toProjectProductsAnswerJSON,
} from "Common/Types/Product/ProjectProductsAnswer";
import { StateListType } from "Common/Utils/StateOrder";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Page from "Common/UI/Components/Page/Page";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import EventStatusPanel from "../../App/FeatureSet/Dashboard/src/Components/EventView/EventStatusPanel";
import ExceptionLayout from "../../App/FeatureSet/Dashboard/src/Pages/Exceptions/View/Layout";
import IncidentLayout from "../../App/FeatureSet/Dashboard/src/Pages/Incidents/View/Layout";
import ScheduleLayout from "../../App/FeatureSet/Dashboard/src/Pages/OnCallDuty/OnCallDutySchedule/Layout";
import ProfileLayout from "../../App/FeatureSet/Dashboard/src/Pages/Profiles/View/Layout";
import TraceLayout from "../../App/FeatureSet/Dashboard/src/Pages/Traces/View/Layout";
import { useNameRecordInLayout } from "../../App/FeatureSet/Dashboard/src/Utils/RecordNamedByItsPage";
import {
  nameException,
  nameTraceOrProfile,
} from "../../App/FeatureSet/Dashboard/src/Utils/TelemetryRecordName";
import DashboardFrame from "./DashboardFrame";
import { LongPage } from "./LongPage";

/*
 * ?header=true&records=true: a record's own page under the header, for what
 * the top bar says once the page's title has scrolled away (#16337,
 * RecordNameInTopBar.spec.ts). The Dashboard's frame (MasterPage), an on-call
 * schedule's and an incident's production layouts with their side menus, and
 * under them enough of a page to scroll: cards, a card a link lands on
 * (#handoffs), a long table whose header sticks under the top bar, and a
 * dialog. The incident's page opens with the production status panel, whose
 * bar of buttons comes in under the top bar, among blocks kept apart by
 * margins, as an episode's page has them.
 *
 * Addresses: on-call-duty/schedules (a list, of no one record),
 * on-call-duty/schedules/<id> and incidents/<id>, by the ids below. ?pins=
 * says how many products the person has pinned to the bar, none to five.
 *
 * And exceptions/<id>, traces/view/<id> and profiles/view/<id> (#22183):
 * their production layouts, around a page that says what it read is called.
 */

const NAMES = {
  // Two schedules told apart by their last word.
  "00000000-0000-4000-8000-000000000a01":
    "Alpha Service - Team X - Business Hours - Primary",
  "00000000-0000-4000-8000-000000000a02":
    "Alpha Service - Team X - Business Hours - Secondary",
  // As long as a schedule's name can be: 100 characters.
  "00000000-0000-4000-8000-000000000a03":
    "Customer payments platform (EMEA, APAC) - Follow the sun, weekends and bank holidays - Escalation 02",
  "00000000-0000-4000-8000-000000000b01":
    "Checkout API returning 502s across us-east-1",
};

const STARTED_AT = new Date("2026-12-30T14:31:07Z");

// What an exception's, a trace's and a profile's page reads of its record.
const TELEMETRY_NAMES = {
  "00000000-0000-4000-8000-000000000c01": nameException({
    exceptionType: "TypeError",
    message: `Cannot read properties of undefined (reading 'customerId') while pricing the cart of a returning customer in eu-west-2, ${"after a retry, ".repeat(20)}`,
  }),
  "4bf92f3577b34da6a3ce929d0e0e4736": nameTraceOrProfile({
    what: "GET /api/v1/orders/{orderId}/items",
    source: "checkout-api",
    startedAt: STARTED_AT,
  }),
  "00000000-0000-4000-8000-000000000e01": nameTraceOrProfile({
    what: "CPU time",
    source: "checkout-api",
    startedAt: STARTED_AT,
  }),
};

const PINNABLE = [
  ProductKey.Monitors,
  ProductKey.Incidents,
  ProductKey.Dashboards,
  ProductKey.StatusPages,
  ProductKey.Kubernetes,
];

const pinned = PINNABLE.slice(
  0,
  Number(new URLSearchParams(window.location.search).get("pins") || 0),
);

// The record a page is of, by its id, and the products the person pinned.
const readHeader = API.get;

API.get = async (options) => {
  if (options.url.toString().endsWith("/project-products")) {
    return new HTTPResponse(
      200,
      toProjectProductsAnswerJSON({
        ...getEmptyProjectProductsAnswer(),
        pinned: pinned,
      }),
      {},
    );
  }

  return readHeader(options);
};

ModelAPI.getItem = async (options) => {
  const record = new options.modelType();
  const id = options.id.toString();

  record._id = id;
  record.name = NAMES[id];
  record.title = NAMES[id];
  record.incidentNumber = 1042;
  record.incidentNumberWithPrefix = "INC-1042";

  return record;
};

function IncidentPage() {
  const [startedAt] = useState(() => {
    return new Date(Date.now() - 10 * 60 * 1000);
  });

  return (
    <div className="space-y-5">
      <EventStatusPanel
        identifier="INC-1042"
        stateList={StateListType.IncidentState}
        states={[
          { id: "identified", name: "Identified", color: Red, order: 1 },
          { id: "acknowledged", name: "Acknowledged", color: Yellow, order: 2 },
          { id: "resolved", name: "Resolved", color: Green, order: 3 },
        ]}
        currentStateId="identified"
        severity={{ name: "Critical Incident", color: Red }}
        durationStartsAt={startedAt}
        actions={[
          {
            id: "incident-acknowledge-btn",
            stateId: "acknowledged",
            label: "Acknowledge",
            icon: IconProp.Check,
            buttonStyle: ButtonStyleType.PRIMARY,
            shortcutKey: "A",
          },
          {
            id: "incident-resolve-btn",
            stateId: "resolved",
            label: "Resolve",
            icon: IconProp.CheckCircle,
            buttonStyle: ButtonStyleType.NORMAL,
            shortcutKey: "R",
          },
        ]}
        onActionClick={() => {}}
      />
      <LongPage />
    </div>
  );
}

function TelemetryPage() {
  const { id } = useParams();

  useNameRecordInLayout({ recordId: id, recordName: TELEMETRY_NAMES[id] });

  return <LongPage />;
}

function ScheduleList() {
  return (
    <Page title="On-Call Schedules">
      <LongPage />
    </Page>
  );
}

export default function RecordPageFixture() {
  return (
    <Routes>
      <PageRoute path="/dashboard/:projectId" element={<DashboardFrame />}>
        <PageRoute path="on-call-duty/schedules" element={<ScheduleList />} />
        <PageRoute
          path="on-call-duty/schedules/:id"
          element={<ScheduleLayout />}
        >
          <PageRoute index element={<LongPage />} />
        </PageRoute>
        <PageRoute path="incidents/:id" element={<IncidentLayout />}>
          <PageRoute index element={<IncidentPage />} />
        </PageRoute>
        <PageRoute path="exceptions/:id" element={<ExceptionLayout />}>
          <PageRoute index element={<TelemetryPage />} />
        </PageRoute>
        <PageRoute path="traces/view/:id" element={<TraceLayout />}>
          <PageRoute index element={<TelemetryPage />} />
        </PageRoute>
        <PageRoute path="profiles/view/:id" element={<ProfileLayout />}>
          <PageRoute index element={<TelemetryPage />} />
        </PageRoute>
      </PageRoute>
    </Routes>
  );
}
