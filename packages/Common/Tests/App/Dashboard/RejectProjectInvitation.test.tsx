import "@testing-library/jest-dom";
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * REJECT, ON PROJECT INVITATIONS (#22367).
 *
 * It was the table's own Delete, which sends DELETE /team-member/:id. That
 * takes a permission in the invitation's project, which somebody who is only
 * invited does not have, so nobody could turn an invitation down there. Reject
 * asks POST /team-member/:id/leave now, which is made for it, and is there
 * whatever the reader may do in the project they have open.
 *
 * The real page, its table stood in for by one that records its props, and the
 * real row actions for the question.
 */

type CapturedTableProps = {
  isDeleteable: boolean;
  actionButtons: Array<ActionButtonSchema<TeamMember>>;
};

let capturedTableProps: CapturedTableProps | null = null;

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: CapturedTableProps) => {
      capturedTableProps = props;
      return null;
    },
  };
});

jest.mock("../../../UI/Components/Page/Page", () => {
  return {
    __esModule: true,
    default: (props: { children: React.ReactNode }) => {
      return <>{props.children}</>;
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, opts?: { defaultValue?: string }): string => {
          return opts?.defaultValue ?? key;
        },
      };
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      getUserId: (): null => {
        return null;
      },
    },
  };
});

import ProjectInvitations from "../../../../App/FeatureSet/Dashboard/src/Pages/Global/ProjectInvitations";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import EventName from "../../../../App/FeatureSet/Dashboard/src/Utils/EventName";
import ActionButtonSchema from "../../../UI/Components/ActionButton/ActionButtonSchema";
import RowActions from "../../../UI/Components/ActionButton/RowActions";
import API from "../../../UI/Utils/API/API";
import GlobalEvents from "../../../UI/Utils/GlobalEvents";
import ProjectUtil from "../../../UI/Utils/Project";
import Project from "../../../Models/DatabaseModels/Project";
import TeamMember from "../../../Models/DatabaseModels/TeamMember";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import { ErrorFunction, VoidFunction } from "../../../Types/FunctionTypes";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";

const OPEN_PROJECT_ID: string = "22367000-0000-4000-8000-000000000001";
const INVITATION_ID: string = "22367000-0000-4000-8000-0000000000a1";

type Request = { url: URL; headers?: JSONObject };

let postSpy: SpyInstance<typeof API.post>;
let eventSpy: SpyInstance<typeof GlobalEvents.dispatchEvent>;
let answer: () => unknown;

function invitation(): TeamMember {
  const project: Project = new Project();
  project.name = "Acme Rockets";

  const membership: TeamMember = new TeamMember();
  membership._id = INVITATION_ID;
  membership.project = project;
  membership.hasAcceptedInvitation = false;

  return membership;
}

// The page's own actions, drawn on a row as its table draws them.
function drawRow(refresh: () => void): void {
  render(
    <ProjectInvitations
      {...({
        pageRoute: new Route("/dashboard/project-invitations"),
        currentProject: null,
      } as unknown as PageComponentProps)}
    />,
  );

  render(
    <RowActions<TeamMember>
      item={invitation()}
      actionButtons={capturedTableProps!.actionButtons.map(
        (action: ActionButtonSchema<TeamMember>) => {
          return {
            ...action,
            // The list hands its actions what reads its rows again.
            onClick: (
              item: TeamMember,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ): void => {
              action.onClick(item, onCompleteAction, onError, {
                refresh: refresh,
              });
            },
          };
        },
      )}
    />,
  );
}

async function pressReject(): Promise<void> {
  const more: HTMLElement | null = screen.queryByRole("button", {
    name: /more actions/i,
  });

  if (more) {
    fireEvent.click(more);
  }

  fireEvent.click((await screen.findAllByText("Reject"))[0]!);
  await screen.findByTestId("modal");
}

beforeEach(() => {
  capturedTableProps = null;
  answer = (): unknown => {
    return new HTTPResponse<JSONObject>(200, { left: true }, {});
  };

  // The project they have open is another one.
  getJestSpyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(
    new ObjectID(OPEN_PROJECT_ID),
  );
  postSpy = jest
    .spyOn(API, "post")
    .mockImplementation((async (): Promise<unknown> => {
      return answer();
    }) as never) as unknown as SpyInstance<typeof API.post>;
  eventSpy = jest
    .spyOn(GlobalEvents, "dispatchEvent")
    .mockImplementation((): void => {}) as unknown as SpyInstance<
    typeof GlobalEvents.dispatchEvent
  >;
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("rejecting an invitation", () => {
  test("asks first, naming the project and what goes with it", async () => {
    drawRow((): void => {});

    expect(capturedTableProps!.isDeleteable).toBe(false);

    await pressReject();

    expect(screen.getByTestId("modal")).toHaveTextContent("Reject invitation");
    expect(screen.getByTestId("modal")).toHaveTextContent(
      "Reject the invitation to Acme Rockets? This rejects your invitations to all of its teams, and you need a new one to join.",
    );
    expect(postSpy).not.toHaveBeenCalled();
  });

  test("leaves the project, and reads the list and the bell again", async () => {
    const refresh: () => void = jest.fn() as unknown as () => void;
    drawRow(refresh);

    await pressReject();
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(refresh).toHaveBeenCalledTimes(1);
    });

    expect(postSpy).toHaveBeenCalledTimes(1);
    const request: Request = postSpy.mock.calls[0]![0] as unknown as Request;
    expect(request.url.toString()).toMatch(
      new RegExp(`/team-member/${INVITATION_ID}/leave$`),
    );
    // Not held to the project they have open.
    expect(request.headers?.["tenantid"]).toBeUndefined();
    expect(eventSpy).toHaveBeenCalledWith(
      EventName.PROJECT_INVITATIONS_REFRESH,
    );
    await waitFor(() => {
      expect(screen.queryByTestId("modal")).toBeNull();
    });
  });

  test("says why in the question when the server refuses", async () => {
    answer = (): unknown => {
      return new HTTPErrorResponse(
        404,
        { message: "Team membership not found." },
        {},
      );
    };
    const refresh: () => void = jest.fn() as unknown as () => void;
    drawRow(refresh);

    await pressReject();
    fireEvent.click(screen.getByTestId("modal-footer-submit-button"));

    await waitFor(() => {
      expect(screen.getByTestId("modal")).toHaveTextContent(
        "Team membership not found.",
      );
    });
    expect(refresh).not.toHaveBeenCalled();
  });
});
