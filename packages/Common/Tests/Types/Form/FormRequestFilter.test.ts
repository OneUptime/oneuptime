import {
  filterFormRequests,
  FormRequestFilter,
  isFormRequestClosed,
  PublicFormRequestState,
} from "../../../Types/Form/FormFollowUp";
import {
  getStatusPageFormFollowUpAddPersonRoute,
  getStatusPageFormFollowUpReplyRoute,
  getStatusPageFormFollowUpRoute,
  getStatusPageFormFollowUpStopRoute,
  getStatusPageFormRoute,
  getStatusPageFormsListRoute,
  getStatusPageFormSubmitRoute,
} from "../../../Types/StatusPage/StatusPageForms";
import { describe, expect, test } from "@jest/globals";

describe("FormRequestFilter and StatusPageForms routes", () => {
  const openState: PublicFormRequestState = {
    name: "Investigating",
    color: "#f59e0b",
    isClosed: false,
  };

  const closedState: PublicFormRequestState = {
    name: "Resolved",
    color: "#10b981",
    isClosed: true,
  };

  test("isFormRequestClosed treats null and isClosed=true as closed, and isClosed=false as open", () => {
    expect(isFormRequestClosed(null)).toBe(true);
    expect(isFormRequestClosed(closedState)).toBe(true);
    expect(isFormRequestClosed(openState)).toBe(false);
  });

  test("filterFormRequests filters All, Open, and Closed while preserving order", () => {
    type RequestRow = {
      id: string;
      state: PublicFormRequestState | null;
    };

    const requests: Array<RequestRow> = [
      { id: "1", state: openState },
      { id: "2", state: closedState },
      { id: "3", state: null },
      { id: "4", state: { name: "Acknowledged", isClosed: false } },
    ];

    expect(
      filterFormRequests(requests, FormRequestFilter.All).map(
        (r: RequestRow): string => {
          return r.id;
        },
      ),
    ).toEqual(["1", "2", "3", "4"]);

    expect(
      filterFormRequests(requests, FormRequestFilter.Open).map(
        (r: RequestRow): string => {
          return r.id;
        },
      ),
    ).toEqual(["1", "4"]);

    expect(
      filterFormRequests(requests, FormRequestFilter.Closed).map(
        (r: RequestRow): string => {
          return r.id;
        },
      ),
    ).toEqual(["2", "3"]);
  });

  test("StatusPageForms route builders encode statusPageId and formId cleanly", () => {
    const spId: string = "11111111-1111-4111-8111-111111111111";
    const formId: string = "22222222-2222-4222-8222-222222222222";

    expect(getStatusPageFormsListRoute(spId)).toBe(`/forms/${spId}`);
    expect(getStatusPageFormRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}`,
    );
    expect(getStatusPageFormSubmitRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}/submit`,
    );
    expect(getStatusPageFormFollowUpRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}/follow-up`,
    );
    expect(getStatusPageFormFollowUpReplyRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}/follow-up/reply`,
    );
    expect(getStatusPageFormFollowUpAddPersonRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}/follow-up/people`,
    );
    expect(getStatusPageFormFollowUpStopRoute(spId, formId)).toBe(
      `/forms/${spId}/${formId}/follow-up/stop`,
    );
  });
});
