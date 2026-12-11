import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import { ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT } from "Common/Types/EnterpriseLicense/EnterpriseLicensePage";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import EnterpriseLicenseContacts from "Common/Utils/EnterpriseLicense/EnterpriseLicenseContacts";
import { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import ConfirmModal from "Common/UI/Components/Modal/ConfirmModal";
import { ACCOUNTS_URL, APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import React, { FunctionComponent, ReactElement, useState } from "react";
import { useTranslation } from "react-i18next";

/*
 * CUSTOMER ACCESS, ON A LICENSE'S PAGE IN THE ADMIN DASHBOARD (#13779).
 *
 * Who at the customer is told about the license - its email and its other
 * contacts - and whether their license email has gone out yet. Two
 * actions: send the license email again (a contact lost it, or a new
 * contact was added), and revoke every link to the license page (one was
 * forwarded somewhere it should not be). The contacts are changed with
 * Edit License, beside the rest of the license.
 */

export enum CustomerAccessAction {
  SendLicenseEmail = "send-license-email",
  RevokePageLinks = "revoke-page-links",
}

export const getCustomerAccessRoute: (
  licenseId: ObjectID,
  action: CustomerAccessAction,
) => URL = (licenseId: ObjectID, action: CustomerAccessAction): URL => {
  return URL.fromString(APP_API_URL.toString()).addRoute(
    `/enterprise-license/${licenseId.toString()}/${action}`,
  );
};

// Where a contact asks for a new link to the license page.
export const getLicensePageAddress: () => string = (): string => {
  return URL.fromString(ACCOUNTS_URL.toString())
    .addRoute(new Route(`/${ENTERPRISE_LICENSE_PAGE_ROUTE_SEGMENT}`))
    .toString();
};

export interface ComponentProps {
  licenseId: ObjectID;
  // Its email, other contacts and whether its license email is still to go.
  license: EnterpriseLicense | null;
  // After an action: the license and its activity are read again.
  onChanged: () => void;
}

const CustomerAccessCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();

  const [confirming, setConfirming] = useState<CustomerAccessAction | null>(
    null,
  );
  const [isWorking, setIsWorking] = useState<boolean>(false);
  const [error, setError] = useState<string>("");
  const [notice, setNotice] = useState<string>("");

  const contacts: Array<string> = props.license
    ? EnterpriseLicenseContacts.getContacts({
        email: props.license.email,
        otherContactEmails: props.license.otherContactEmails,
      })
    : [];

  const run: (action: CustomerAccessAction) => Promise<void> = async (
    action: CustomerAccessAction,
  ): Promise<void> => {
    setIsWorking(true);
    setError("");
    setNotice("");

    try {
      const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.post<JSONObject>({
          url: getCustomerAccessRoute(props.licenseId, action),
          data: {},
        });

      if (response instanceof HTTPErrorResponse) {
        throw response;
      }

      if (action === CustomerAccessAction.RevokePageLinks) {
        const revokedCount: number = Number(response.data?.["revokedCount"]);

        setNotice(
          t("pages.enterpriseLicenseView.pageLinksRevoked", {
            count: Number.isFinite(revokedCount) ? revokedCount : 0,
          }),
        );
      } else {
        const delivery: unknown = response.data?.["deliveryStatus"];
        const recipients: unknown = response.data?.["recipients"];
        const count: number = Array.isArray(recipients) ? recipients.length : 0;

        if (delivery === EnterpriseLicenseEmailDelivery.Failed) {
          setError(t("pages.enterpriseLicenseView.licenseEmailFailed"));
        } else if (delivery === EnterpriseLicenseEmailDelivery.PartlySent) {
          setNotice(t("pages.enterpriseLicenseView.licenseEmailPartlySent"));
        } else {
          setNotice(
            t("pages.enterpriseLicenseView.licenseEmailSent", { count }),
          );
        }
      }

      setConfirming(null);
      props.onChanged();
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setConfirming(null);
    } finally {
      setIsWorking(false);
    }
  };

  const getStatus: () => string = (): string => {
    if (!props.license?.isLicenseEmailPending) {
      return "";
    }

    return contacts.length > 0
      ? t("pages.enterpriseLicenseView.licenseEmailPending")
      : t("pages.enterpriseLicenseView.licenseEmailWaiting");
  };

  const status: string = getStatus();

  return (
    <Card
      title={t("pages.enterpriseLicenseView.customerAccessCardTitle")}
      description={t(
        "pages.enterpriseLicenseView.customerAccessCardDescription",
      )}
      buttons={[
        {
          title: t("pages.enterpriseLicenseView.sendLicenseEmailButton"),
          buttonStyle: ButtonStyleType.NORMAL,
          icon: IconProp.Email,
          disabled: contacts.length === 0,
          tooltip:
            contacts.length === 0
              ? t("pages.enterpriseLicenseView.noContacts")
              : undefined,
          onClick: () => {
            setError("");
            setNotice("");
            setConfirming(CustomerAccessAction.SendLicenseEmail);
          },
        },
        {
          title: t("pages.enterpriseLicenseView.revokePageLinksButton"),
          buttonStyle: ButtonStyleType.DANGER_OUTLINE,
          icon: IconProp.Lock,
          onClick: () => {
            setError("");
            setNotice("");
            setConfirming(CustomerAccessAction.RevokePageLinks);
          },
        },
      ]}
    >
      <div
        className="space-y-4"
        data-testid="enterprise-license-customer-access"
      >
        <div>
          <div className="text-sm text-gray-500">
            {t("pages.enterpriseLicenseView.contactsTitle")}
          </div>
          {contacts.length === 0 ? (
            <p
              className="mt-1 text-sm text-gray-700"
              data-testid="enterprise-license-no-contacts"
            >
              {t("pages.enterpriseLicenseView.noContacts")}
            </p>
          ) : (
            <ul
              className="mt-1 space-y-0.5"
              data-testid="enterprise-license-contacts"
            >
              {contacts.map((email: string): ReactElement => {
                return (
                  <li key={email} className="text-sm text-gray-900">
                    <bdi className="[overflow-wrap:anywhere]">{email}</bdi>
                  </li>
                );
              })}
            </ul>
          )}
        </div>

        {status ? (
          <p
            className="text-sm text-gray-700"
            data-testid="enterprise-license-email-status"
          >
            {status}
          </p>
        ) : (
          <></>
        )}

        <p className="text-sm text-gray-500">
          {t("pages.enterpriseLicenseView.licensePageAddress", {
            url: getLicensePageAddress(),
          })}
        </p>

        {notice ? (
          <p
            role="status"
            className="text-sm text-gray-900"
            data-testid="enterprise-license-customer-access-notice"
          >
            {notice}
          </p>
        ) : (
          <></>
        )}

        {error ? <ErrorMessage message={error} /> : <></>}
      </div>

      {confirming === CustomerAccessAction.SendLicenseEmail ? (
        <ConfirmModal
          title={t("pages.enterpriseLicenseView.sendLicenseEmailButton")}
          isTitleTranslated={true}
          description={t(
            "pages.enterpriseLicenseView.sendLicenseEmailDescription",
          )}
          submitButtonText={t(
            "pages.enterpriseLicenseView.sendLicenseEmailSubmit",
          )}
          submitButtonType={ButtonStyleType.PRIMARY}
          isLoading={isWorking}
          onClose={() => {
            setConfirming(null);
          }}
          onSubmit={() => {
            run(CustomerAccessAction.SendLicenseEmail).catch((err: Error) => {
              setError(API.getFriendlyMessage(err));
            });
          }}
        />
      ) : (
        <></>
      )}

      {confirming === CustomerAccessAction.RevokePageLinks ? (
        <ConfirmModal
          title={t("pages.enterpriseLicenseView.revokePageLinksButton")}
          isTitleTranslated={true}
          description={t(
            "pages.enterpriseLicenseView.revokePageLinksDescription",
          )}
          submitButtonText={t(
            "pages.enterpriseLicenseView.revokePageLinksSubmit",
          )}
          submitButtonType={ButtonStyleType.DANGER}
          isLoading={isWorking}
          onClose={() => {
            setConfirming(null);
          }}
          onSubmit={() => {
            run(CustomerAccessAction.RevokePageLinks).catch((err: Error) => {
              setError(API.getFriendlyMessage(err));
            });
          }}
        />
      ) : (
        <></>
      )}
    </Card>
  );
};

export default CustomerAccessCard;
