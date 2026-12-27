import ProjectUtil from "Common/UI/Utils/Project";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import { ActionButtonPlacement } from "Common/UI/Components/ActionButton/ActionButtonSchema";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import { EMPTY_TABLE_CREATE_BUTTON_TEST_ID } from "Common/UI/Components/ModelTable/ModelTableEmptyState";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import User from "Common/UI/Utils/User";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import UserIncomingCallNumber from "Common/Models/DatabaseModels/UserIncomingCallNumber";
import { phoneNumberInLine } from "Common/Types/PhoneNumberDirection";
import React, { ReactElement, useEffect, useState } from "react";
import OneUptimeDate from "Common/Types/Date";
import NotificationChannelOffPanel from "./NotificationChannelOffPanel";
import {
  isAddingOffered,
  ProjectChannelState,
  useProjectChannelState,
} from "./ProjectNotificationChannels";
import {
  ChannelGatedMethodList,
  getChannelGatedMethodList,
  ProjectNotificationChannel,
} from "./ProjectNotificationChannelsCopy";
import VerificationCodeModal from "./VerificationCodeModal";
import { VerificationCodeChannel } from "./VerificationCodeChannels";

/*
 * THE PHONE THAT RINGS A PERSON FOR INCOMING CALLS (#13129).
 *
 * An incoming call policy rings a person on the number they verified here
 * or, when there is none, on the first one they verified for call
 * notifications. The page says which number that is now, where it comes
 * from, and offers the one thing to do about it:
 *
 *   - no number here: the one that rings, or that none does, and one button
 *     to have another phone ring;
 *   - a number here that waits for its code: Verify, and what rings until
 *     then;
 *   - a verified number here: how to change it. A person has one, so a
 *     second is refused and none is offered.
 */

export const RINGING_NUMBER_TEST_ID: string = "incoming-call-ringing-number";

const RINGS_NUMBER: string = translationKey(
  "Incoming calls ring {{phoneNumber}}",
);
const RINGS_OWN_NUMBER: string = translationKey(
  "Incoming calls ring {{phoneNumber}}. To use another phone, delete this number and add the other one.",
);
const RINGS_CALL_NUMBER_UNTIL_VERIFIED: string = translationKey(
  "Incoming calls ring {{phoneNumber}}, your number for call notifications, until you verify the number below.",
);
const RINGS_NOTHING_UNTIL_VERIFIED: string = translationKey(
  "Incoming calls ring none of your phones until you verify the number below.",
);

const IncomingCallNumber: () => JSX.Element = (): ReactElement => {
  const translator: Translator = useTranslator();

  // The number whose verify dialog is open.
  const [verifyItem, setVerifyItem] = useState<UserIncomingCallNumber | null>(
    null,
  );
  const [refreshToggle, setRefreshToggle] = useState<string>(
    OneUptimeDate.getCurrentDate().toString(),
  );
  const [isAdding, setIsAdding] = useState<boolean>(false);
  // The numbers here, the oldest first, as the list last read them.
  const [numbers, setNumbers] = useState<Array<UserIncomingCallNumber>>([]);
  /*
   * The number for call notifications that rings when none here is verified:
   * null when there is none either, undefined until it is read.
   */
  const [callNumber, setCallNumber] = useState<string | null | undefined>(
    undefined,
  );
  const [error, setError] = useState<string>("");

  /*
   * Numbers here are verified by text message, so the server refuses a new
   * one (and a code sent again) while the project has SMS off. The list then
   * offers no way to add one and the verify dialog says why it cannot send a
   * code: the panel at the list's top says so too, with the SMS switch
   * itself for those who may turn it on.
   */
  const channelState: ProjectChannelState = useProjectChannelState(
    ProjectNotificationChannel.SMS,
  );
  const canAdd: boolean = isAddingOffered(channelState);

  const readCallNumber: () => Promise<void> = async (): Promise<void> => {
    setError("");

    try {
      // The one the server rings: the oldest that is verified.
      const result: ListResult<UserCall> = await ModelAPI.getList<UserCall>({
        modelType: UserCall,
        query: {
          projectId: ProjectUtil.getCurrentProjectId()!,
          userId: User.getUserId(),
          isVerified: true,
        },
        limit: 1,
        skip: 0,
        select: { phone: true },
        sort: { createdAt: SortOrder.Ascending },
      });

      setCallNumber(result.data[0]?.phone?.toString() || null);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
  };

  useEffect(() => {
    void readCallNumber();
  }, []);

  if (error) {
    return (
      <ErrorMessage
        message={error}
        onRefreshClick={() => {
          void readCallNumber();
        }}
      />
    );
  }

  if (callNumber === undefined) {
    return <PageSkeleton shape="table" />;
  }

  const ownNumber: string | undefined = numbers
    .find((item: UserIncomingCallNumber): boolean => {
      return Boolean(item.isVerified);
    })
    ?.phone?.toString();

  const sayItRings: (sentence: string, phoneNumber: string) => string = (
    sentence: string,
    phoneNumber: string,
  ): string => {
    return translator.translateTemplate(sentence, {
      phoneNumber: phoneNumberInLine(phoneNumber, translator.language),
    });
  };

  // What rings, said over the numbers here.
  const getRingingSentence: () => string = (): string => {
    if (ownNumber) {
      return sayItRings(RINGS_OWN_NUMBER, ownNumber);
    }

    return callNumber
      ? sayItRings(RINGS_CALL_NUMBER_UNTIL_VERIFIED, callNumber)
      : translator.translateText(RINGS_NOTHING_UNTIL_VERIFIED) || "";
  };

  return (
    <>
      <ModelTable<UserIncomingCallNumber>
        modelType={UserIncomingCallNumber}
        userPreferencesKey={"user-incoming-call-number-table"}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          userId: User.getUserId().toString(),
        }}
        // The server rings the oldest that is verified.
        sortBy="createdAt"
        sortOrder={SortOrder.Ascending}
        refreshToggle={refreshToggle}
        onFetchSuccess={(items: Array<UserIncomingCallNumber>) => {
          setNumbers(items);
        }}
        onBeforeCreate={(
          model: UserIncomingCallNumber,
        ): Promise<UserIncomingCallNumber> => {
          model.projectId = ProjectUtil.getCurrentProjectId()!;
          model.userId = User.getUserId();
          return Promise.resolve(model);
        }}
        /*
         * Adding a number texts its code unless it matches an already-verified
         * Call phone number for this project (issue #11675), in which case it
         * is marked verified immediately without asking for a second code.
         */
        onCreateSuccess={(
          item: UserIncomingCallNumber,
        ): Promise<UserIncomingCallNumber> => {
          if (!item.isVerified) {
            setVerifyItem(item);
          }

          return Promise.resolve(item);
        }}
        createVerb={"Add"}
        singularName="Phone Number"
        actionButtons={[
          {
            title: "Verify",
            buttonStyleType: ButtonStyleType.SUCCESS_OUTLINE,
            icon: IconProp.Check,
            /*
             * Entering the code is what an unverified row is waiting for, so
             * Verify is the row's button, whatever else the row offers.
             */
            placement: ActionButtonPlacement.Primary,
            isVisible: (item: UserIncomingCallNumber): boolean => {
              if (item["isVerified"]) {
                return false;
              }

              return true;
            },
            /*
             * The one way to verify, and to get a new code: sending another
             * one is in the dialog, next to the field it is for.
             */
            onClick: async (
              item: UserIncomingCallNumber,
              onCompleteAction: VoidFunction,
              onError: ErrorFunction,
            ) => {
              try {
                setVerifyItem(item);
                onCompleteAction();
              } catch (err) {
                onCompleteAction();
                onError(err as Error);
              }
            },
          },
        ]}
        id="user-incoming-call-number"
        name="User Settings > Incoming Call Policy > Phone Numbers"
        isDeleteable={true}
        isEditable={false}
        // Added from the empty list only: a person has one number here.
        isCreateable={false}
        showCreateForm={isAdding}
        onCreateEditModalClose={() => {
          setIsAdding(false);
        }}
        topContent={
          <>
            <NotificationChannelOffPanel
              list={ChannelGatedMethodList.IncomingCallNumber}
              state={channelState}
            />
            {numbers.length > 0 ? (
              <p
                className="mb-5 text-sm text-gray-900"
                data-testid={RINGING_NUMBER_TEST_ID}
              >
                {getRingingSentence()}
              </p>
            ) : (
              <></>
            )}
          </>
        }
        cardProps={{
          title: "Phone Number for Incoming Calls",
          description:
            "The phone that rings when somebody calls one of this project's numbers and it is your turn to answer.",
        }}
        emptyState={{
          title: callNumber
            ? sayItRings(RINGS_NUMBER, callNumber)
            : getChannelGatedMethodList(
                ChannelGatedMethodList.IncomingCallNumber,
              ).noItemsWhileOff,
          description: callNumber
            ? translationKey("It is your number for call notifications.")
            : canAdd
              ? translationKey("Add a number, so that callers can reach you.")
              : undefined,
          icon: IconProp.Call,
          actions: canAdd
            ? [
                {
                  title: callNumber
                    ? translationKey("Use Another Number")
                    : translationKey("Add Phone Number"),
                  icon: IconProp.Add,
                  dataTestId: EMPTY_TABLE_CREATE_BUTTON_TEST_ID,
                  onClick: (): void => {
                    setIsAdding(true);
                  },
                },
              ]
            : [],
        }}
        formFields={[
          {
            field: {
              phone: true,
            },
            title: "Phone Number",
            fieldType: FormFieldSchemaType.Phone,
            required: true,
            placeholder: "+11234567890",
            validation: {
              minLength: 2,
            },
            disableSpellCheck: true,
          },
        ]}
        showRefreshButton={true}
        filters={[]}
        columns={[
          {
            field: {
              phone: true,
            },
            title: "Phone Number",
            type: FieldType.Phone,
            disableSort: true,
          },
          {
            field: {
              isVerified: true,
            },
            title: "Verified",
            type: FieldType.Boolean,
            disableSort: true,
          },
        ]}
      />

      {verifyItem ? (
        <VerificationCodeModal
          channel={VerificationCodeChannel.IncomingCallNumber}
          itemId={verifyItem.id?.toString() || verifyItem._id || ""}
          destination={verifyItem.phone?.toString() || ""}
          onClose={() => {
            setVerifyItem(null);
          }}
          onVerified={() => {
            setRefreshToggle(OneUptimeDate.getCurrentDate().toString());
          }}
        />
      ) : (
        <></>
      )}
    </>
  );
};

export default IncomingCallNumber;
