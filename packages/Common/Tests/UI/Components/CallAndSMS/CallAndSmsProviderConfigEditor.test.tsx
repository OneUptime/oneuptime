import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import React from "react";
import CallAndSmsProviderConfigEditor from "../../../../UI/Components/CallAndSMS/CallAndSmsProviderConfigEditor";
import { CallAndSmsProviderType } from "../../../../Types/CallAndSMS/CallAndSmsProviderType";
import { TwilioMessageKind } from "../../../../Utils/Project/TwilioAccount";

describe("CallAndSmsProviderConfigEditor delivery report callback URL", () => {
  afterEach(() => {
    cleanup();
  });

  test("shows the finished copyable AWS SMS delivery callback URL with the saved secret", () => {
    render(
      <CallAndSmsProviderConfigEditor
        channel={TwilioMessageKind.SMS}
        isEditing={true}
        providerType={CallAndSmsProviderType.AwsEndUserMessaging}
        notificationBaseUrl="https://oneuptime.example.com/notification"
        savedDeliveryReportSecret="aws-saved-token-123"
        values={{ region: "us-east-1", originationIdentity: "+14155550100" }}
        onProviderTypeChange={jest.fn()}
        onChange={jest.fn()}
      />,
    );

    expect(
      screen.getByTestId("provider-delivery-callback-url-value"),
    ).toHaveTextContent(
      "https://oneuptime.example.com/notification/sms/aws-status-callback/aws-saved-token-123",
    );
    expect(
      screen.getByTestId("copy-delivery-callback-url"),
    ).toBeInTheDocument();
  });

  test("shows the finished Azure SMS delivery callback URL without an id path segment and prefers a newly typed secret", () => {
    render(
      <CallAndSmsProviderConfigEditor
        channel={TwilioMessageKind.SMS}
        isEditing={true}
        providerType={CallAndSmsProviderType.AzureCommunicationServices}
        notificationBaseUrl="https://oneuptime.example.com/notification"
        savedDeliveryReportSecret="az-old-secret"
        values={{
          endpoint: "https://acme.communication.azure.com",
          fromNumber: "+14155550100",
          webhookSecret: "az-custom-secret",
        }}
        onProviderTypeChange={jest.fn()}
        onChange={jest.fn()}
      />,
    );

    expect(
      screen.getByTestId("provider-delivery-callback-url-value"),
    ).toHaveTextContent(
      "https://oneuptime.example.com/notification/sms/azure-acs-events/az-custom-secret",
    );
  });

  test("shows a pending notice when creating an AWS or Azure provider before a secret exists", () => {
    render(
      <CallAndSmsProviderConfigEditor
        channel={TwilioMessageKind.SMS}
        isEditing={false}
        providerType={CallAndSmsProviderType.AzureCommunicationServices}
        notificationBaseUrl="https://oneuptime.example.com/notification"
        values={{}}
        onProviderTypeChange={jest.fn()}
        onChange={jest.fn()}
      />,
    );

    expect(
      screen.getByTestId("provider-delivery-callback-url-pending"),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId("provider-delivery-callback-url-value"),
    ).toBeNull();
  });

  test("hides the SMS delivery callback box for voice-only mode and providers that attach callbacks per message", () => {
    const { rerender } = render(
      <CallAndSmsProviderConfigEditor
        channel={TwilioMessageKind.Call}
        isEditing={true}
        providerType={CallAndSmsProviderType.AzureCommunicationServices}
        notificationBaseUrl="https://oneuptime.example.com/notification"
        savedDeliveryReportSecret="az-saved-secret"
        values={{}}
        onProviderTypeChange={jest.fn()}
        onChange={jest.fn()}
      />,
    );

    expect(screen.queryByTestId("provider-delivery-callback-url")).toBeNull();

    rerender(
      <CallAndSmsProviderConfigEditor
        channel={TwilioMessageKind.SMS}
        isEditing={true}
        providerType={CallAndSmsProviderType.Telnyx}
        notificationBaseUrl="https://oneuptime.example.com/notification"
        values={{}}
        onProviderTypeChange={jest.fn()}
        onChange={jest.fn()}
      />,
    );

    expect(screen.queryByTestId("provider-delivery-callback-url")).toBeNull();
  });
});
