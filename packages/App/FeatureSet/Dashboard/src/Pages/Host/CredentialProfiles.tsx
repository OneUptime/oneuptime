import PageComponentProps from "../PageComponentProps";
import HostCredentialProfile from "Common/Models/DatabaseModels/HostCredentialProfile";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Color from "Common/Types/Color";
import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "Common/Types/HostCollection/HostCollectionProtocol";
import HostCredentialAuthMethod from "Common/Types/HostCollection/HostCredentialAuthMethod";
import SnmpAuthProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "Common/Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "Common/Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import { EMPTY_VALUE_MARK } from "Common/UI/Components/Detail/EmptyValue";
import { FormFieldCollapsibleSection } from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import FormValues from "Common/UI/Components/Forms/Types/FormValues";
import { getAdvancedFormSection } from "Common/UI/Components/Forms/Utils/AdvancedFormSection";
import ModelTable from "Common/UI/Components/ModelTable/ModelTable";
import Pill from "Common/UI/Components/Pill/Pill";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import FieldType from "Common/UI/Components/Types/FieldType";
import DropdownUtil from "Common/UI/Utils/Dropdown";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { Fragment, FunctionComponent, ReactElement } from "react";

const PROTOCOL_OPTIONS: Array<{ value: string; label: string }> = [
  {
    value: HostCollectionProtocol.SSH,
    label: HostCollectionProtocolUtil.getDisplayName(
      HostCollectionProtocol.SSH,
    ),
  },
  {
    value: HostCollectionProtocol.WinRM,
    label: HostCollectionProtocolUtil.getDisplayName(
      HostCollectionProtocol.WinRM,
    ),
  },
  {
    value: HostCollectionProtocol.SNMP,
    label: HostCollectionProtocolUtil.getDisplayName(
      HostCollectionProtocol.SNMP,
    ),
  },
  {
    value: HostCollectionProtocol.Redfish,
    label: HostCollectionProtocolUtil.getDisplayName(
      HostCollectionProtocol.Redfish,
    ),
  },
];

const AUTH_METHOD_OPTIONS: Array<{ value: string; label: string }> = [
  {
    value: HostCredentialAuthMethod.SshKey,
    label: "SSH Private Key (Recommended for Linux)",
  },
  {
    value: HostCredentialAuthMethod.SshPassword,
    label: "SSH Password",
  },
  {
    value: HostCredentialAuthMethod.WinRmNtlm,
    label: "WinRM NTLM (Recommended for Windows)",
  },
  {
    value: HostCredentialAuthMethod.WinRmBasic,
    label: "WinRM Basic (HTTPS only)",
  },
  {
    value: HostCredentialAuthMethod.SnmpV3,
    label: "SNMPv3 (Authenticated / Encrypted)",
  },
  {
    value: HostCredentialAuthMethod.SnmpV2c,
    label: "SNMPv2c (Community String)",
  },
  {
    value: HostCredentialAuthMethod.RedfishBasic,
    label: "Redfish BMC Basic (Read-only)",
  },
];

export function getAuthMethodLabel(
  method: HostCredentialAuthMethod | undefined,
): string {
  switch (method) {
    case HostCredentialAuthMethod.SshKey:
      return "SSH Private Key";
    case HostCredentialAuthMethod.SshPassword:
      return "SSH Password";
    case HostCredentialAuthMethod.WinRmNtlm:
      return "WinRM NTLM";
    case HostCredentialAuthMethod.WinRmBasic:
      return "WinRM Basic";
    case HostCredentialAuthMethod.SnmpV2c:
      return "SNMPv2c";
    case HostCredentialAuthMethod.SnmpV3:
      return "SNMPv3";
    case HostCredentialAuthMethod.RedfishBasic:
      return "Redfish Basic";
    default:
      return method || EMPTY_VALUE_MARK;
  }
}

export function getSavedSecretSummary(item: HostCredentialProfile): string {
  const parts: Array<string> = [];

  if (item.isSshPrivateKeySet) {
    parts.push("SSH Key");
  }

  if (item.isSshPassphraseSet) {
    parts.push("Passphrase");
  }

  if (item.isPasswordSet) {
    parts.push("Password");
  }

  if (item.isSnmpCommunitySet) {
    parts.push("Community");
  }

  if (item.isSnmpV3AuthKeySet) {
    parts.push("Auth Key");
  }

  if (item.isSnmpV3PrivKeySet) {
    parts.push("Priv Key");
  }

  return parts.join(", ");
}

const MORE_BASIC_FIELDS: FormFieldCollapsibleSection<HostCredentialProfile> =
  getAdvancedFormSection<HostCredentialProfile>();

const MORE_CREDENTIAL_FIELDS: FormFieldCollapsibleSection<HostCredentialProfile> =
  getAdvancedFormSection<HostCredentialProfile>({
    id: "credentials-more",
  });

const HostCredentialProfiles: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <Fragment>
      <ModelTable<HostCredentialProfile>
        modelType={HostCredentialProfile}
        id="host-credential-profiles-table"
        name="Hosts > Credential Profiles"
        userPreferencesKey="host-credential-profiles-table"
        query={{
          projectId: ProjectUtil.getCurrentProjectId()!,
        }}
        isDeleteable={true}
        isEditable={true}
        isCreateable={true}
        isViewable={false}
        sortBy="name"
        sortOrder={SortOrder.Ascending}
        searchableFields={["name", "description", "username"]}
        filters={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              username: true,
            },
            title: "Username",
            type: FieldType.Text,
          },
        ]}
        cardProps={{
          title: "Credential Profiles",
          description:
            "Reusable read-only credentials for SSH, WinRM, SNMP, and Redfish hosts. Secrets are encrypted at rest and never returned to the dashboard or API.",
        }}
        noItemsMessage="No credential profiles yet. Create one to share encrypted read-only credentials across your agentless hosts."
        selectMoreFields={{
          isPasswordSet: true,
          isSshPrivateKeySet: true,
          isSshPassphraseSet: true,
          isSnmpCommunitySet: true,
          isSnmpV3AuthKeySet: true,
          isSnmpV3PrivKeySet: true,
        }}
        formSteps={[
          {
            title: "Basic Info",
            id: "basic-info",
          },
          {
            title: "Credentials",
            id: "credentials",
          },
          {
            title: "SNMPv3 Security",
            id: "snmp-v3",
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.SnmpV3;
            },
          },
        ]}
        formFields={[
          {
            field: {
              name: true,
            },
            title: "Name",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.Text,
            required: true,
            placeholder: "Production Linux SSH (read-only)",
          },
          {
            field: {
              protocol: true,
            },
            title: "Protocol",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.Dropdown,
            required: true,
            dropdownOptions: PROTOCOL_OPTIONS,
            doNotShowWhenEditing: true,
          },
          {
            field: {
              authMethod: true,
            },
            title: "Authentication Method",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.Dropdown,
            required: true,
            dropdownOptions: AUTH_METHOD_OPTIONS,
          },
          {
            field: {
              description: true,
            },
            title: "Description",
            stepId: "basic-info",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "Dedicated unprivileged oneuptime user for web fleet",
            collapsibleSection: MORE_BASIC_FIELDS,
          },
          {
            field: {
              username: true,
            },
            title: "Username",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "oneuptime",
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod !== HostCredentialAuthMethod.SnmpV2c;
            },
          },
          {
            field: {
              sshPrivateKey: true,
            },
            title: "SSH Private Key (PEM / OpenSSH)",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.LongText,
            required: false,
            placeholder: "-----BEGIN OPENSSH PRIVATE KEY-----",
            description:
              "Encrypted at rest and never shown again. Leave blank while editing to keep the saved key.",
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.SshKey;
            },
          },
          {
            field: {
              password: true,
            },
            title: "Password",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.Password,
            required: false,
            description:
              "Encrypted at rest and never shown again. Leave blank while editing to keep the saved password.",
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return (
                values.authMethod === HostCredentialAuthMethod.SshPassword ||
                values.authMethod === HostCredentialAuthMethod.WinRmNtlm ||
                values.authMethod === HostCredentialAuthMethod.WinRmBasic ||
                values.authMethod === HostCredentialAuthMethod.RedfishBasic
              );
            },
          },
          {
            field: {
              snmpCommunity: true,
            },
            title: "SNMPv2c Community String",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.Password,
            required: false,
            placeholder: "public",
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.SnmpV2c;
            },
          },
          {
            field: {
              winRmDomain: true,
            },
            title: "Windows Domain",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.Text,
            required: false,
            placeholder: "CORP",
            description:
              "Leave empty for local accounts or UPN usernames (user@domain.local).",
            collapsibleSection: MORE_CREDENTIAL_FIELDS,
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.WinRmNtlm;
            },
          },
          {
            field: {
              sshPassphrase: true,
            },
            title: "SSH Key Passphrase",
            stepId: "credentials",
            fieldType: FormFieldSchemaType.Password,
            required: false,
            collapsibleSection: MORE_CREDENTIAL_FIELDS,
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.SshKey;
            },
          },
          {
            field: {
              snmpV3SecurityLevel: true,
            },
            title: "SNMPv3 Security Level",
            stepId: "snmp-v3",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(SnmpSecurityLevel),
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return values.authMethod === HostCredentialAuthMethod.SnmpV3;
            },
          },
          {
            field: {
              snmpV3AuthProtocol: true,
            },
            title: "SNMPv3 Auth Protocol",
            stepId: "snmp-v3",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(SnmpAuthProtocol),
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return (
                values.authMethod === HostCredentialAuthMethod.SnmpV3 &&
                values.snmpV3SecurityLevel !== SnmpSecurityLevel.NoAuthNoPriv
              );
            },
          },
          {
            field: {
              snmpV3AuthKey: true,
            },
            title: "SNMPv3 Auth Passphrase",
            stepId: "snmp-v3",
            fieldType: FormFieldSchemaType.Password,
            required: false,
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return (
                values.authMethod === HostCredentialAuthMethod.SnmpV3 &&
                values.snmpV3SecurityLevel !== SnmpSecurityLevel.NoAuthNoPriv
              );
            },
          },
          {
            field: {
              snmpV3PrivProtocol: true,
            },
            title: "SNMPv3 Privacy Protocol",
            stepId: "snmp-v3",
            fieldType: FormFieldSchemaType.Dropdown,
            required: false,
            dropdownOptions:
              DropdownUtil.getDropdownOptionsFromEnum(SnmpPrivProtocol),
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return (
                values.authMethod === HostCredentialAuthMethod.SnmpV3 &&
                values.snmpV3SecurityLevel === SnmpSecurityLevel.AuthPriv
              );
            },
          },
          {
            field: {
              snmpV3PrivKey: true,
            },
            title: "SNMPv3 Privacy Passphrase",
            stepId: "snmp-v3",
            fieldType: FormFieldSchemaType.Password,
            required: false,
            showIf: (values: FormValues<HostCredentialProfile>): boolean => {
              return (
                values.authMethod === HostCredentialAuthMethod.SnmpV3 &&
                values.snmpV3SecurityLevel === SnmpSecurityLevel.AuthPriv
              );
            },
          },
        ]}
        columns={[
          {
            field: {
              name: true,
            },
            title: "Name",
            type: FieldType.Text,
          },
          {
            field: {
              protocol: true,
            },
            title: "Protocol",
            type: FieldType.Element,
            getElement: (item: HostCredentialProfile): ReactElement => {
              if (!item.protocol) {
                return <TableEmptyValue />;
              }

              return (
                <Pill
                  text={HostCollectionProtocolUtil.getDisplayName(
                    item.protocol,
                  )}
                  isUserContent={true}
                  color={new Color("#4f46e5")}
                />
              );
            },
          },
          {
            field: {
              authMethod: true,
            },
            title: "Authentication",
            type: FieldType.Element,
            getElement: (item: HostCredentialProfile): ReactElement => {
              return (
                <span>
                  {getValueOrQuietDash(getAuthMethodLabel(item.authMethod))}
                </span>
              );
            },
          },
          {
            field: {
              username: true,
            },
            title: "Username",
            type: FieldType.Element,
            getElement: (item: HostCredentialProfile): ReactElement => {
              return item.username ? (
                <span className="font-mono text-xs text-gray-700">
                  {item.username}
                </span>
              ) : (
                <TableEmptyValue />
              );
            },
          },
          {
            field: {
              _id: true,
            },
            title: "Saved Secrets",
            type: FieldType.Element,
            getElement: (item: HostCredentialProfile): ReactElement => {
              const summary: string = getSavedSecretSummary(item);
              return summary ? (
                <span className="text-xs text-gray-600">{summary}</span>
              ) : (
                <TableEmptyValue />
              );
            },
          },
          {
            field: {
              createdAt: true,
            },
            title: "Created",
            type: FieldType.DateTime,
            hideOnMobile: true,
          },
        ]}
      />
    </Fragment>
  );
};

export default HostCredentialProfiles;
