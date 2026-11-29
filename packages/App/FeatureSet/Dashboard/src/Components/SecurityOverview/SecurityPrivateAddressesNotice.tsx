import { canUpdateProjectColumns } from "../../Pages/Settings/ProjectColumnEditGate";
import { getTrustedAutomaticallyRoute } from "../SecurityEvents/TrustedProxies/TrustedProxiesPlaces";
import {
  PRIVATE_ADDRESSES_NOTICE_DISMISS,
  PRIVATE_ADDRESSES_NOTICE_NOT_DISMISSED,
  PRIVATE_ADDRESSES_NOTICE_REVIEW,
  PRIVATE_ADDRESSES_NOTICE_TEST_IDS,
  PRIVATE_ADDRESSES_NOTICE_TEXT,
  PRIVATE_ADDRESSES_NOTICE_TITLE,
} from "./SecurityPrivateAddressesNoticeCopy";
import Project from "Common/Models/DatabaseModels/Project";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import ObjectID from "Common/Types/ObjectID";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import ErrorSentence from "Common/UI/Components/ErrorMessage/ErrorSentence";
import Icon from "Common/UI/Components/Icon/Icon";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * SECURITY EVENTS > OVERVIEW: A PROJECT THAT STILL TRUSTS EVERY PRIVATE
 * ADDRESS AS A PROXY (#11499).
 *
 * A project from before #11389 keeps Private Addresses on, so none starts
 * naming its HTTP proxies inside its network as attackers without having
 * been asked. Trusted Automatically says what that risks, but a project's
 * owners see it there only if they open the page. So the Overview - where
 * they already look - tells them once: what it risks, and one click to the
 * switch (Security Events > Connections, the More settings fold open at
 * Trusted Automatically), where they list their proxies and turn it off.
 *
 * Shown only to a reader who may change Private Addresses (a Project
 * Owner, a Project Admin or a Security Admin): anyone else could do
 * nothing about it, nor put it away. Gone for good once it is off, or once
 * someone dismisses it - for the project, so the next owner is not told it
 * again (Project.securityPrivateAddressesNoticeDismissedAt). A project that
 * could not be read shows nothing: the notice is never a guess.
 */

export const PRIVATE_ADDRESSES_NOTICE_COLUMNS: Array<string> = [
  "securityTrustPrivateAddresses",
  "securityPrivateAddressesNoticeDismissedAt",
];

// Whether the notice is said: Private Addresses on, nobody dismissed it, and the reader may do something about it.
export function isPrivateAddressesNoticeShown(data: {
  trustsPrivateAddresses: boolean | undefined;
  dismissedAt: Date | string | null | undefined;
  mayChange: boolean;
}): boolean {
  return (
    data.mayChange && data.trustsPrivateAddresses === true && !data.dismissedAt
  );
}

const SecurityPrivateAddressesNotice: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const [project, setProject] = useState<Project | null>(null);
  const [isDismissing, setIsDismissing] = useState<boolean>(false);
  const [isDismissed, setIsDismissed] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();
  const projectIdText: string = projectId?.toString() || "";
  // Nobody else is told: they could neither turn it off nor put it away.
  const mayChange: boolean = canUpdateProjectColumns(
    PRIVATE_ADDRESSES_NOTICE_COLUMNS,
  );

  useEffect(() => {
    let isCurrent: boolean = true;

    if (!projectIdText || !mayChange) {
      return;
    }

    ModelAPI.getItem<Project>({
      modelType: Project,
      id: new ObjectID(projectIdText),
      select: {
        securityTrustPrivateAddresses: true,
        securityPrivateAddressesNoticeDismissedAt: true,
      },
    })
      .then((read: Project | null) => {
        if (isCurrent) {
          setProject(read);
        }
      })
      .catch(() => {
        // A project that cannot be read shows no notice.
      });

    return () => {
      isCurrent = false;
    };
  }, [projectIdText, mayChange]);

  if (
    !project ||
    !projectId ||
    isDismissed ||
    !isPrivateAddressesNoticeShown({
      trustsPrivateAddresses: project.securityTrustPrivateAddresses,
      dismissedAt: project.securityPrivateAddressesNoticeDismissedAt,
      mayChange,
    })
  ) {
    return <></>;
  }

  const dismiss: () => Promise<void> = async (): Promise<void> => {
    setIsDismissing(true);
    setError("");

    try {
      await ModelAPI.updateById<Project>({
        modelType: Project,
        id: projectId,
        data: {
          securityPrivateAddressesNoticeDismissedAt:
            OneUptimeDate.getCurrentDate(),
        },
      });
      setIsDismissed(true);
    } catch (caught) {
      setError(API.getFriendlyMessage(caught));
    }

    setIsDismissing(false);
  };

  return (
    <section
      aria-labelledby={`${PRIVATE_ADDRESSES_NOTICE_TEST_IDS.notice}-title`}
      className="rounded-xl border border-amber-200 bg-white p-5 shadow-sm sm:p-6"
      data-testid={PRIVATE_ADDRESSES_NOTICE_TEST_IDS.notice}
    >
      <div className="flex items-start gap-4">
        <div
          className="flex h-10 w-10 flex-shrink-0 items-center justify-center rounded-lg bg-amber-50 text-amber-600 max-sm:hidden"
          aria-hidden="true"
        >
          <Icon icon={IconProp.Alert} className="h-5 w-5" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex items-start justify-between gap-3">
            <h2
              id={`${PRIVATE_ADDRESSES_NOTICE_TEST_IDS.notice}-title`}
              className="text-base font-semibold text-gray-900"
            >
              {translator.translateText(PRIVATE_ADDRESSES_NOTICE_TITLE) ||
                PRIVATE_ADDRESSES_NOTICE_TITLE}
            </h2>
            <div className="-my-0.5 flex-shrink-0">
              <Button
                title={PRIVATE_ADDRESSES_NOTICE_DISMISS}
                buttonStyle={ButtonStyleType.SECONDARY_LINK}
                buttonSize={ButtonSize.Small}
                disabled={isDismissing}
                dataTestId={PRIVATE_ADDRESSES_NOTICE_TEST_IDS.dismiss}
                onClick={() => {
                  void dismiss();
                }}
              />
            </div>
          </div>
          <p className="mt-1 max-w-3xl text-sm text-gray-600">
            {translator.translateText(PRIVATE_ADDRESSES_NOTICE_TEXT) ||
              PRIVATE_ADDRESSES_NOTICE_TEXT}
          </p>
          <div className="mt-4 flex flex-wrap items-center gap-2">
            <Button
              title={PRIVATE_ADDRESSES_NOTICE_REVIEW}
              buttonStyle={ButtonStyleType.PRIMARY}
              buttonSize={ButtonSize.Small}
              dataTestId={PRIVATE_ADDRESSES_NOTICE_TEST_IDS.review}
              onClick={() => {
                Navigation.navigate(getTrustedAutomaticallyRoute());
              }}
            />
          </div>
          {error ? (
            <div
              className="mt-2 text-sm text-red-700"
              data-testid={PRIVATE_ADDRESSES_NOTICE_TEST_IDS.error}
            >
              <ErrorSentence
                template={PRIVATE_ADDRESSES_NOTICE_NOT_DISMISSED}
                error={error}
              />
            </div>
          ) : (
            <></>
          )}
        </div>
      </div>
    </section>
  );
};

export default SecurityPrivateAddressesNotice;
