import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import React from "react";
import getJestMockFunction, { MockFunction } from "../../MockType";

const getListMock: MockFunction = getJestMockFunction();
const createMock: MockFunction = getJestMockFunction();
const toastSuccessMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return new ObjectID("11675400-0000-4000-8000-000000000001");
      },
      getCurrentProject: () => {
        return null;
      },
      getCurrentPlan: () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Utils/User", () => {
  return {
    __esModule: true,
    default: {
      isMasterAdmin: () => {
        return false;
      },
      isLoggedIn: () => {
        return true;
      },
      getUserId: () => {
        return new ObjectID("11675400-0000-4000-8000-000000000002");
      },
    },
  };
});

jest.mock("../../../UI/Utils/Toast", () => {
  return {
    __esModule: true,
    default: {
      success: (...args: Array<any>) => {
        return toastSuccessMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getCommonHeaders: () => {
        return {};
      },
      getList: (...args: Array<any>) => {
        return getListMock(...args);
      },
      create: (...args: Array<any>) => {
        return createMock(...args);
      },
      getItem: async () => {
        return null;
      },
    },
  };
});

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { topContent?: React.ReactNode }) => {
      return <div data-testid="mock-model-table">{props.topContent}</div>;
    },
  };
});

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/ProjectNotificationChannels",
  () => {
    return {
      __esModule: true,
      ProjectChannelState: { On: "On", Off: "Off", Unknown: "Unknown" },
      useProjectChannelState: () => {
        return "On";
      },
      isAddingOffered: () => {
        return true;
      },
      canChangeProjectNotificationChannels: () => {
        return false;
      },
    };
  },
);

import IncomingCallNumber from "../../../../App/FeatureSet/Dashboard/src/Components/NotificationMethods/IncomingCallNumber";
import UserCall from "../../../Models/DatabaseModels/UserCall";
import UserIncomingCallNumber from "../../../Models/DatabaseModels/UserIncomingCallNumber";
import ObjectID from "../../../Types/ObjectID";
import Phone from "../../../Types/Phone";

const VERIFIED_PHONE: string = "+14155550199";

describe("IncomingCallNumber UI reusing verified Call phone numbers (issue #11675)", () => {
  beforeEach(() => {
    const verifiedCall: UserCall = new UserCall();
    verifiedCall._id = "11675400-0000-4000-8000-000000000010";
    verifiedCall.phone = new Phone(VERIFIED_PHONE);
    verifiedCall.isVerified = true;

    getListMock.mockResolvedValue({
      data: [verifiedCall],
      count: 1,
      skip: 0,
      limit: 50,
    });
    createMock.mockResolvedValue({ data: { isVerified: true } });
  });

  afterEach(() => {
    cleanup();
    jest.clearAllMocks();
  });

  test("offers 1-click reuse of verified Call phone numbers via PhoneNumberText without SMS verification dialog", async () => {
    render(<IncomingCallNumber />);

    const panel: HTMLElement = await screen.findByTestId(
      "reuse-verified-call-number-panel",
    );
    expect(panel).toHaveTextContent(VERIFIED_PHONE);
    // Rendered inside PhoneNumberText (<bdi dir="ltr">).
    expect(panel.querySelector('bdi[dir="ltr"]')).toHaveTextContent(
      VERIFIED_PHONE,
    );

    const reuseBtn: HTMLElement = screen.getByTestId(
      `reuse-call-number-${VERIFIED_PHONE}`,
    );

    await act(async () => {
      fireEvent.click(reuseBtn);
    });

    await waitFor(() => {
      expect(createMock).toHaveBeenCalledTimes(1);
    });

    const createCall: any = createMock.mock.calls[0]![0];
    expect(createCall.modelType).toBe(UserIncomingCallNumber);
    expect(createCall.model.phone.toString()).toBe(VERIFIED_PHONE);
    expect(toastSuccessMock).toHaveBeenCalled();
  });
});
