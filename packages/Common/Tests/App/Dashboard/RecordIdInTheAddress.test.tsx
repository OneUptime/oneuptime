// Must stay the first import: the client's URLs are built from HOST on load.
import "../../UI/Utils/API/DashboardHost";
import FakeAxiosServer, {
  FakeTransport,
  SentRequest,
} from "../../UI/Utils/API/FakeAxiosServer";
import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import axios from "axios";
import React from "react";
import { MemoryRouter, Route as PageRoute, Routes } from "react-router-dom";
import FormsCopy from "../../../../App/FeatureSet/Dashboard/src/Components/FormBuilder/FormsCopy";
import FormOnSubmit from "../../../../App/FeatureSet/Dashboard/src/Pages/Forms/View/OnSubmit";
import HTTPMethod from "../../../Types/API/HTTPMethod";
import Route from "../../../Types/API/Route";
import { APP_API_URL } from "../../../UI/Config";

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and fake only the call.
  return Object.assign(
    jest.fn(),
    jest.requireActual("axios") as Record<string, unknown>,
  );
});

/*
 * A LINK TO A DASHBOARD PAGE CHOOSES THE PAGE'S RECORD, NEVER ITS REQUEST.
 *
 * Most pages of a record read its id from their address (useParams, which
 * hands it over decoded) and ask the API for it at once, as the person who
 * is signed in. A link that holds a path where the id goes must not turn
 * that read into a request to another route.
 *
 * A form's On Submit page stands here for all of them: the real page, router
 * and clients run, and a scripted server stands in for axios.
 */

const mockedAxios: FakeTransport = axios as unknown as FakeTransport;

const FORM_ID: string = "5f8a1c2e-3b4d-4e6f-8a9b-0c1d2e3f4a5b";

const FORM_URL: string = `${APP_API_URL.toString()}/form/${FORM_ID}/get-item`;

let server: FakeAxiosServer;

function openPage(segment: string): void {
  const path: string = `/forms/${segment}/on-submit`;

  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <PageRoute
          path="/forms/:id/on-submit"
          element={
            <FormOnSubmit
              pageRoute={new Route("/forms")}
              currentProject={null}
              hasPaymentMethod={false}
            />
          }
        />
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  server = new FakeAxiosServer(mockedAxios);
});

afterEach(() => {
  cleanup();
});

describe("a page of a record, opened from a link", () => {
  test.each([
    `..%2Felsewhere%2F${FORM_ID}%3F`,
    `%2E%2E%2F%2E%2E%2Felsewhere%2F${FORM_ID}%3F`,
    `${FORM_ID}%2F..%2Felsewhere%23`,
    `${FORM_ID}%2Felsewhere%3F`,
    `..%252Felsewhere%252F${FORM_ID}`,
  ])(
    "with %s for an id, says the record is not there and asks no route",
    async (segment: string) => {
      openPage(segment);

      expect(
        await screen.findByText(FormsCopy.formNotFound),
      ).toBeInTheDocument();
      expect(server.sent).toEqual([]);
    },
  );

  test("with a record's id, asks for that record", async () => {
    server.on(HTTPMethod.POST, FORM_URL, [
      { status: 404, data: { message: "Form not found." } },
    ]);

    openPage(FORM_ID);

    await waitFor(() => {
      expect(
        server.sent.map((request: SentRequest): string => {
          return request.url;
        }),
      ).toEqual([FORM_URL]);
    });

    expect(await screen.findByText(FormsCopy.formNotFound)).toBeInTheDocument();
  });
});
