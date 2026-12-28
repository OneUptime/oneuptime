import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import * as React from "react";
import FixProductionVerdict from "../../../../App/FeatureSet/Dashboard/src/Components/AI/FixProductionVerdict";
import CodeRepository from "../../../Models/DatabaseModels/CodeRepository";
import FixProductionCheck from "../../../Types/AI/FixProductionCheck";
import FixProductionStatus from "../../../Types/AI/FixProductionStatus";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import { JSONObject } from "../../../Types/JSON";
import API from "../../../UI/Utils/API/API";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import PermissionGate, {
  ModelAction,
  PermissionCheckableModel,
  PermissionGateResult,
} from "../../../UI/Utils/PermissionGate";
import { goTo, PROJECT_ID } from "./SideMenuHarness";

const PR_ID: string = "33333333-3333-4333-8333-333333333333";
const ROUND2_RUN_ID: string = "44444444-4444-4444-8444-444444444444";
const REVERT_RUN_ID: string = "55555555-5555-4555-8555-555555555555";
const REVERT_PR_URL: string = "https://github.com/acme/checkout/pull/99";

let postSpy: ReturnType<typeof jest.spyOn>;
let navigateSpy: ReturnType<typeof jest.spyOn>;
let canEditCodeRepository: boolean = true;

describe("FixProductionVerdict regressed-fix action buttons", () => {
  beforeEach(() => {
    goTo(`/dashboard/${PROJECT_ID}/telemetry/exceptions/1`);
    canEditCodeRepository = true;

    postSpy = jest.spyOn(API, "post");
    navigateSpy = jest.spyOn(Navigation, "navigate").mockImplementation(() => {
      return undefined;
    });
    jest.spyOn(ModelAPI, "getCommonHeaders").mockReturnValue({});

    const realCheckPermissions: typeof PermissionGate.checkPermissions =
      PermissionGate.checkPermissions.bind(PermissionGate);

    jest
      .spyOn(PermissionGate, "checkPermissions")
      .mockImplementation(
        (
          permissions: Parameters<typeof PermissionGate.checkPermissions>[0],
          options: Parameters<typeof PermissionGate.checkPermissions>[1],
        ): PermissionGateResult => {
          const codeRepoUpdatePerms: ReturnType<
            typeof PermissionGate.getModelPermissions
          > = PermissionGate.getModelPermissions(
            new CodeRepository() as PermissionCheckableModel,
            ModelAction.Update,
          );
          const isCodeRepoUpdate: boolean =
            permissions.length === codeRepoUpdatePerms.length &&
            permissions.every(
              (
                p: Parameters<
                  typeof PermissionGate.checkPermissions
                >[0][number],
                idx: number,
              ): boolean => {
                return p === codeRepoUpdatePerms[idx];
              },
            );

          if (isCodeRepoUpdate) {
            return canEditCodeRepository
              ? { isAllowed: true }
              : {
                  isAllowed: false,
                  disabledReason:
                    options?.sentence ||
                    "Ask a Project Admin for permission to edit code repositories to run this action.",
                };
          }

          return realCheckPermissions(permissions, options);
        },
      );
  });

  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("renders Try Round-2 Fix and Open Revert PR on full Regressed cards with pullRequestId", () => {
    render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception happened 18 times after v2.4.1 shipped.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    expect(
      screen.getByTestId("fix-production-regressed-actions"),
    ).toBeInTheDocument();
    expect(screen.getByTestId("fix-production-retry-round2")).toHaveTextContent(
      "Try Round-2 Fix",
    );
    expect(screen.getByTestId("fix-production-open-revert")).toHaveTextContent(
      "Open Revert PR",
    );
  });

  test("hides action buttons on Verified cards, compact pills, and cards without pullRequestId", () => {
    const { rerender } = render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Verified,
          check: FixProductionCheck.Exception,
          summary: "No occurrences since v2.4.1 shipped.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    expect(screen.queryByTestId("fix-production-regressed-actions")).toBeNull();

    rerender(
      <FixProductionVerdict
        isCompact={true}
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Still happening.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    expect(screen.queryByTestId("fix-production-regressed-actions")).toBeNull();

    rerender(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Still happening.",
        }}
      />,
    );

    expect(screen.queryByTestId("fix-production-regressed-actions")).toBeNull();
  });

  test("clicking Try Round-2 Fix calls /retry-regressed-fix and switches to View Round-2 Fix", async () => {
    const onActionCompleted: Mock<() => void> = jest.fn<() => void>();

    postSpy.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        { runId: ROUND2_RUN_ID, alreadyExisted: false },
        {},
      ) as never,
    );

    render(
      <FixProductionVerdict
        onActionCompleted={onActionCompleted}
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception recurred.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("fix-production-retry-round2"));
    });

    await waitFor(() => {
      expect(postSpy).toHaveBeenCalledTimes(1);
    });

    const request: JSONObject = postSpy.mock.calls[0]![0] as JSONObject;
    expect(String(request["url"])).toMatch(
      /\/ai-agent-task-pull-request\/retry-regressed-fix$/,
    );
    expect(request["data"]).toEqual({ pullRequestId: PR_ID });
    expect(onActionCompleted).toHaveBeenCalledTimes(1);

    const viewButton: HTMLElement = await screen.findByTestId(
      "fix-production-view-round2",
    );
    expect(viewButton).toHaveTextContent("View Round-2 Fix");

    fireEvent.click(viewButton);
    expect(navigateSpy).toHaveBeenCalledTimes(1);
    const navigatedRoute: Route = navigateSpy.mock.calls[0]![0] as Route;
    expect(navigatedRoute.toString()).toContain(ROUND2_RUN_ID);
  });

  test("clicking Open Revert PR calls /revert-pull-request and shows View Revert PR link when opened directly", async () => {
    postSpy.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          mode: "Opened",
          alreadyExisted: false,
          pullRequestUrl: REVERT_PR_URL,
          pullRequestNumber: 99,
        },
        {},
      ) as never,
    );

    render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception recurred.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("fix-production-open-revert"));
    });

    await waitFor(() => {
      expect(postSpy).toHaveBeenCalledTimes(1);
    });

    const request: JSONObject = postSpy.mock.calls[0]![0] as JSONObject;
    expect(String(request["url"])).toMatch(
      /\/ai-agent-task-pull-request\/revert-pull-request$/,
    );
    expect(request["data"]).toEqual({ pullRequestId: PR_ID });

    const revertLink: HTMLElement = await screen.findByTestId(
      "fix-production-view-revert-pr",
    );
    expect(revertLink).toHaveTextContent("View Revert PR");
    expect(revertLink).toHaveAttribute("href", REVERT_PR_URL);
  });

  test("clicking Open Revert PR switches to View Revert Task when Runner fallback queues a run", async () => {
    postSpy.mockResolvedValueOnce(
      new HTTPResponse<JSONObject>(
        200,
        {
          mode: "Queued",
          alreadyExisted: false,
          runId: REVERT_RUN_ID,
        },
        {},
      ) as never,
    );

    render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception recurred.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("fix-production-open-revert"));
    });

    const viewRevertTask: HTMLElement = await screen.findByTestId(
      "fix-production-view-revert-task",
    );
    expect(viewRevertTask).toHaveTextContent("View Revert Task");

    fireEvent.click(viewRevertTask);
    expect(navigateSpy).toHaveBeenCalledTimes(1);
    expect((navigateSpy.mock.calls[0]![0] as Route).toString()).toContain(
      REVERT_RUN_ID,
    );
  });

  test("disables action buttons when user lacks CodeRepository Update permission", () => {
    canEditCodeRepository = false;

    render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception recurred.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    expect(screen.getByTestId("fix-production-retry-round2")).toBeDisabled();
    expect(screen.getByTestId("fix-production-open-revert")).toBeDisabled();
  });

  test("surfaces API error message inline with role=alert without throwing", async () => {
    postSpy.mockResolvedValueOnce(
      new HTTPErrorResponse(
        400,
        {
          message: "Merge commit SHA is missing for this pull request.",
        },
        {},
      ) as never,
    );

    render(
      <FixProductionVerdict
        production={{
          status: FixProductionStatus.Regressed,
          check: FixProductionCheck.Exception,
          summary: "Exception recurred.",
          pullRequestId: PR_ID,
          canRevert: true,
        }}
      />,
    );

    await act(async (): Promise<void> => {
      fireEvent.click(screen.getByTestId("fix-production-open-revert"));
    });

    const alert: HTMLElement = await screen.findByTestId(
      "fix-production-action-error",
    );
    expect(alert).toHaveAttribute("role", "alert");
    expect(alert).toHaveTextContent(
      "Merge commit SHA is missing for this pull request.",
    );
  });
});
