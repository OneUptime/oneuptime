import ProjectUtil from "Common/UI/Utils/Project";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { ErrorFunction, VoidFunction } from "Common/Types/FunctionTypes";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import { ActionButtonPlacement } from "Common/UI/Components/ActionButton/ActionButtonSchema";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import Icon from "Common/UI/Components/Icon/Icon";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import PhoneNumberText from "Common/UI/Components/PhoneNumber/PhoneNumberText";
import FieldType from "Common/UI/Components/Types/FieldType";
import API from "Common/UI/Utils/API/API";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import Toast from "Common/UI/Utils/Toast";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import User from "Common/UI/Utils/User";
import UserCall from "Common/Models/DatabaseModels/UserCall";
import UserIncomingCallNumber from "Common/Models/DatabaseModels/UserIncomingCallNumber";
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

const IncomingCallNumber: () => JSX.Element = (): ReactElement => {
  const translator: Translator = useTranslator();

  // The number whose verify dialog is open.
  const [verifyItem, setVerifyItem] = useState<UserIncomingCallNumber | null>(
    null,
  );
  const [refreshToggle, setRefreshToggle] = useState<string>(
    OneUptimeDate.getCurrentDate().toString(),
  );
  const [verifiedCallNumbers, setVerifiedCallNumbers] = useState<
    Array<UserCall>
  >([]);
  const [hasVerifiedIncomingNumber, setHasVerifiedIncomingNumber] =
    useState<boolean>(false);
  const [reusingPhoneText, setReusingPhoneText] = useState<string | null>(null);
  const [reuseError, setReuseError] = useState<string>("");

  /*
   * Numbers here are verified by text message, so the server refuses a new
   * one (and a code sent again) while the project has SMS off. The list then
   * offers no Add button and the verify dialog says why it cannot send one:
   * the panel at the list's top says so too, with the SMS switch itself for
   * those who may turn it on.
   *
   * Already-verified Call phone numbers (UserCall) can still be reused in one
   * click without sending a duplicate SMS (issue #11675), and incoming call
   * routing also falls back to a verified Call phone number automatically.
   */
  const channelState: ProjectChannelState = useProjectChannelState(
    ProjectNotificationChannel.SMS,
  );
  const isChannelOff: boolean = channelState === ProjectChannelState.Off;

  useEffect(() => {
    let isCurrent: boolean = true;
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
    const userId: ObjectID = User.getUserId();

    if (!projectId || !userId) {
      return undefined;
    }

    ModelAPI.getList<UserCall>({
      modelType: UserCall,
      query: {
        projectId: projectId,
        userId: userId,
        isVerified: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      select: {
        _id: true,
        phone: true,
      },
      sort: {},
    })
      .then((result: ListResult<UserCall>) => {
        if (!isCurrent) {
          return;
        }
        const uniqueByPhone: Map<string, UserCall> = new Map<
          string,
          UserCall
        >();
        for (const callRow of result.data || []) {
          const phoneText: string = callRow.phone?.toString() || "";
          if (phoneText && !uniqueByPhone.has(phoneText)) {
            uniqueByPhone.set(phoneText, callRow);
          }
        }
        setVerifiedCallNumbers(Array.from(uniqueByPhone.values()));
      })
      .catch(() => {
        if (!isCurrent) {
          return;
        }
        setVerifiedCallNumbers([]);
      });

    return () => {
      isCurrent = false;
    };
  }, [refreshToggle]);

  const handleReuseVerifiedCallNumber: (phone: Phone) => Promise<void> = async (
    phone: Phone,
  ): Promise<void> => {
    const phoneText: string = phone.toString();
    setReusingPhoneText(phoneText);
    setReuseError("");

    try {
      const model: UserIncomingCallNumber = new UserIncomingCallNumber();
      model.projectId = ProjectUtil.getCurrentProjectId()!;
      model.userId = User.getUserId();
      model.phone = phone;

      await ModelAPI.create<UserIncomingCallNumber>({
        model: model,
        modelType: UserIncomingCallNumber,
      });

      Toast.success(
        translator.translateText(
          "Verified phone number added for incoming calls.",
        ) || "Verified phone number added for incoming calls.",
      );
      setRefreshToggle(OneUptimeDate.getCurrentDate().toString());
    } catch (err) {
      setReuseError(API.getFriendlyMessage(err));
    } finally {
      setReusingPhoneText(null);
    }
  };

  const showReusePanel: boolean =
    !hasVerifiedIncomingNumber && verifiedCallNumbers.length > 0;

  return (
    <>
      <ModelTable<UserIncomingCallNumber>
        modelType={UserIncomingCallNumber}
        userPreferencesKey={"user-incoming-call-number-table"}
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
          userId: User.getUserId().toString(),
        }}
        refreshToggle={refreshToggle}
        onFetchSuccess={(items: Array<UserIncomingCallNumber>) => {
          setHasVerifiedIncomingNumber(
            (items || []).some((item: UserIncomingCallNumber): boolean => {
              return Boolean(item.isVerified);
            }),
          );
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
          } else {
            Toast.success(
              translator.translateText(
                "Verified phone number added for incoming calls.",
              ) || "Verified phone number added for incoming calls.",
            );
          }

          return Promise.resolve(item);
        }}
        createVerb={"Add"}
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
        isCreateable={isAddingOffered(channelState)}
        topContent={
          <>
            <NotificationChannelOffPanel
              list={ChannelGatedMethodList.IncomingCallNumber}
              state={channelState}
            />
            {showReusePanel && (
              <div
                data-testid="reuse-verified-call-number-panel"
                className="mx-6 mb-4 mt-4 rounded-lg border border-indigo-200 bg-indigo-50 p-4"
              >
                <div className="flex items-start gap-3">
                  <Icon
                    icon={IconProp.Call}
                    className="mt-0.5 h-5 w-5 flex-shrink-0 text-indigo-600"
                  />
                  <div className="min-w-0 flex-1">
                    <h4 className="text-sm font-medium text-indigo-900">
                      {translator.translateText(
                        "Reuse a verified Call phone number",
                      )}
                    </h4>
                    <p className="mt-1 text-xs text-indigo-700">
                      {translator.translateText(
                        "Your verified Call notification phone number already receives routed incoming calls automatically. You can also save it here without verifying by SMS again.",
                      )}
                    </p>
                    <div className="mt-3 space-y-2">
                      {verifiedCallNumbers.map((callRow: UserCall) => {
                        const phoneText: string =
                          callRow.phone?.toString() || "";
                        const isSubmitting: boolean =
                          reusingPhoneText === phoneText;

                        return (
                          <div
                            key={callRow._id?.toString() || phoneText}
                            className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-indigo-200 bg-white px-3 py-2"
                          >
                            <div className="flex items-center gap-2 text-sm font-medium text-gray-900">
                              <PhoneNumberText phoneNumber={callRow.phone} />
                            </div>
                            <Button
                              title="Use verified phone number"
                              icon={IconProp.Check}
                              buttonStyle={ButtonStyleType.OUTLINE}
                              buttonSize={ButtonSize.Small}
                              isLoading={isSubmitting}
                              disabled={Boolean(reusingPhoneText)}
                              dataTestId={`reuse-call-number-${phoneText}`}
                              onClick={() => {
                                if (callRow.phone) {
                                  void handleReuseVerifiedCallNumber(
                                    callRow.phone,
                                  );
                                }
                              }}
                            />
                          </div>
                        );
                      })}
                    </div>
                    {reuseError && (
                      <p className="mt-2 text-xs text-red-600">
                        <ErrorInSentence
                          message={reuseError}
                          showWhereToLook={true}
                        />
                      </p>
                    )}
                  </div>
                </div>
              </div>
            )}
          </>
        }
        cardProps={{
          title: "Phone Numbers for Incoming Call Routing",
          description:
            "Manage phone numbers that receive routed incoming calls for this project. Verified Call notification phone numbers are also reused automatically, or you can save a dedicated number below.",
        }}
        noItemsMessage={
          isChannelOff
            ? getChannelGatedMethodList(
                ChannelGatedMethodList.IncomingCallNumber,
              ).noItemsWhileOff
            : "No phone numbers yet. Add one to receive routed incoming calls."
        }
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
          },
          {
            field: {
              isVerified: true,
            },
            title: "Verified",
            type: FieldType.Boolean,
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
