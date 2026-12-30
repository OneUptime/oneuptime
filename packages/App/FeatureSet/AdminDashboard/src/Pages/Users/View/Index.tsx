import AdminModelAPI from "../../../Utils/ModelAPI";
import {
  getUserLanguageLabelOfCode,
  USER_LANGUAGE_OPTIONS,
} from "../../../Components/User/UserLanguageOptions";
import ObjectID from "Common/Types/ObjectID";
import { getUserChosenLanguage } from "Common/Types/UserLanguage";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import Navigation from "Common/UI/Utils/Navigation";
import TimezoneUtil from "Common/UI/Utils/Timezone";
import User from "Common/Models/DatabaseModels/User";
import React, { FunctionComponent, ReactElement } from "react";
import { useTranslation } from "react-i18next";
import CardModelDetail from "Common/UI/Components/ModelDetail/CardModelDetail";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import FieldType from "Common/UI/Components/Types/FieldType";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import ModelPage from "Common/UI/Components/Page/ModelPage";
import PhoneNumberText from "Common/UI/Components/PhoneNumber/PhoneNumberText";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import SideMenuComponent from "./SideMenu";
import EmptyValue from "Common/UI/Components/Detail/EmptyValue";

const moreProfileFieldsSection: FormFieldCollapsibleSection<User> =
  getAdvancedFormSection<User>();

const Users: FunctionComponent = (): ReactElement => {
  const { t } = useTranslation();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  return (
    <ModelPage
      modelId={modelId}
      modelNameField="email"
      modelType={User}
      modelAPI={AdminModelAPI}
      title={t("pages.userView.title")}
      isTitleTranslated={true}
      breadcrumbLinks={[
        {
          title: t("breadcrumbs.adminDashboard"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.HOME] as Route),
        },
        {
          title: t("breadcrumbs.users"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(RouteMap[PageMap.USERS] as Route),
        },
        {
          title: t("breadcrumbs.user"),
          isTitleTranslated: true,
          to: RouteUtil.populateRouteParams(
            RouteMap[PageMap.USER_VIEW] as Route,
            { modelId: modelId },
          ),
        },
      ]}
      sideMenu={<SideMenuComponent modelId={modelId} />}
    >
      <div>
        <CardModelDetail<User>
          name="User"
          modelAPI={AdminModelAPI}
          cardProps={{
            title: t("pages.userView.cardTitle"),
          }}
          isEditable={true}
          editButtonText={t("pages.userView.editButton")}
          formFields={[
            {
              field: {
                name: true,
              },
              title: "Name",
              fieldType: FormFieldSchemaType.Text,
              required: true,
            },
            {
              field: {
                email: true,
              },
              title: "Email",
              fieldType: FormFieldSchemaType.Email,
              required: true,
            },
            {
              field: {
                isEmailVerified: true,
              },
              title: "Email Verified",
              fieldType: FormFieldSchemaType.Toggle,
              required: false,
            },
            {
              field: {
                companyPhoneNumber: true,
              },
              title: "Phone Number",
              fieldType: FormFieldSchemaType.Phone,
              required: false,
              placeholder: "+14155550100",
              readsLeftToRight: true,
              description:
                "Contact phone number on this user's profile. Admin-entered numbers are labeled unverified.",
              collapsibleSection: moreProfileFieldsSection,
            },
            {
              field: {
                timezone: true,
              },
              title: "Timezone",
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: TimezoneUtil.getTimezoneDropdownOptions(),
              required: false,
              placeholder: "Select Timezone",
              description:
                "Timezone used for dates and times in notifications sent to this user.",
              collapsibleSection: moreProfileFieldsSection,
            },
            {
              field: {
                language: true,
              },
              title: "Language",
              fieldType: FormFieldSchemaType.Dropdown,
              dropdownOptions: USER_LANGUAGE_OPTIONS,
              required: false,
              placeholder: "Not set (English)",
              description:
                "Preferred language for the Dashboard and notifications.",
              collapsibleSection: moreProfileFieldsSection,
            },
            /*
             * `enableTwoFactorAuth` is deliberately NOT editable here.
             *
             * Writing it through this form works, but it is a bare column
             * write: it does not revoke the user's sessions, so an admin who
             * flipped it here would be told two factor auth was now required
             * while everybody already signed in carried on without it. The
             * Authentication page's Two Factor Authentication card posts to
             * an endpoint that does both, and is the one place this is
             * configured. The read-only row below still reports the value.
             */
          ]}
          modelDetailProps={{
            modelType: User,
            id: "model-detail-user",
            fields: [
              {
                field: {
                  _id: true,
                },
                title: "User ID",
                fieldType: FieldType.ObjectID,
              },
              {
                field: {
                  name: true,
                },
                title: "Name",
                fieldType: FieldType.Text,
              },
              {
                field: {
                  email: true,
                },
                title: "Email",
                fieldType: FieldType.Email,
              },
              {
                field: {
                  companyPhoneNumber: true,
                },
                title: "Phone Number",
                fieldType: FieldType.Element,
                getElement: (item: User): ReactElement => {
                  if (!item.companyPhoneNumber) {
                    return <EmptyValue />;
                  }

                  return (
                    <div className="flex flex-wrap items-center gap-2">
                      <PhoneNumberText
                        phoneNumber={item.companyPhoneNumber.toString()}
                      />
                      <Pill
                        text={
                          item.isCompanyPhoneNumberAddedByAdmin
                            ? "Added by admin · Unverified"
                            : "Unverified"
                        }
                        tone={
                          item.isCompanyPhoneNumberAddedByAdmin
                            ? PillTone.Warning
                            : PillTone.Neutral
                        }
                      />
                    </div>
                  );
                },
              },
              {
                field: {
                  timezone: true,
                },
                title: "Timezone",
                fieldType: FieldType.Element,
                getElement: (item: User): ReactElement => {
                  if (!item.timezone) {
                    return <EmptyValue />;
                  }

                  return <span>{item.timezone.toString()}</span>;
                },
              },
              {
                field: {
                  language: true,
                },
                title: "Language",
                fieldType: FieldType.Element,
                getElement: (item: User): ReactElement => {
                  const language: string = getUserChosenLanguage(item);

                  if (!language) {
                    return <EmptyValue />;
                  }

                  return (
                    <IsolatedText text={getUserLanguageLabelOfCode(language)} />
                  );
                },
              },
              {
                field: {
                  isEmailVerified: true,
                },
                title: "Email Verified",
                fieldType: FieldType.Boolean,
                placeholder: t("common.no"),
                isPlaceholderTranslated: true,
              },
              {
                field: {
                  enableTwoFactorAuth: true,
                },
                title: "Two Factor Auth Enabled",
                fieldType: FieldType.Boolean,
                placeholder: t("common.no"),
                isPlaceholderTranslated: true,
              },
              {
                field: {
                  createdByUser: {
                    name: true,
                    email: true,
                  },
                },
                title: "Invited By",
                description:
                  "The user who invited this user to OneUptime. Empty if the user signed up on their own.",
                fieldType: FieldType.Element,
                getElement: (item: User): ReactElement => {
                  if (!item.createdByUser) {
                    return <EmptyValue />;
                  }

                  const name: string | undefined =
                    item.createdByUser.name?.toString() || undefined;
                  const email: string | undefined =
                    item.createdByUser.email?.toString() || undefined;

                  return (
                    <div>
                      <p className="font-medium">
                        {name || email || <EmptyValue />}
                      </p>
                      {name && email ? (
                        <p className="text-xs text-gray-500">{email}</p>
                      ) : null}
                    </div>
                  );
                },
              },
            ],
            selectMoreFields: {
              isCompanyPhoneNumberAddedByAdmin: true,
            },
            modelId: modelId,
          }}
        />
      </div>
    </ModelPage>
  );
};

export default Users;
