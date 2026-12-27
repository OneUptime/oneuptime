import "@testing-library/jest-dom";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import * as React from "react";
import DeviceSnmpPort from "../../../../App/FeatureSet/Dashboard/src/Components/NetworkDevice/DeviceSnmpPort";
import NetworkSnmpCredentialProfile from "../../../Models/DatabaseModels/NetworkSnmpCredentialProfile";
import ObjectID from "../../../Types/ObjectID";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";

/*
 * The port a device is read on over SNMP (issue #20657): its own whichever
 * credentials it has, and that of its credential profile where it has none.
 */

const PROFILE_ID: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

type Read = (...args: Array<unknown>) => Promise<unknown>;

function profileOnPort(port: number | undefined): jest.Mock<Read> {
  const profile: NetworkSnmpCredentialProfile =
    new NetworkSnmpCredentialProfile();
  profile.name = "Core switches";

  if (port !== undefined) {
    profile.snmpPort = port;
  }

  return jest
    .spyOn(ModelAPI, "getItem")
    .mockResolvedValue(profile as never) as unknown as jest.Mock<Read>;
}

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("the SNMP port on a device's settings", () => {
  test.each([
    ["its own, whichever profile it has", 1161, PROFILE_ID, "1161"],
    ["161 without a profile", 161, undefined, "161"],
    ["161 where none is saved", undefined, undefined, "161"],
  ])(
    "is %s, and no profile is read for it",
    (
      _name: string,
      port: number | undefined,
      profileId: ObjectID | undefined,
      shown: string,
    ) => {
      const read: jest.Mock<Read> = profileOnPort(2161);

      const { container } = render(
        <DeviceSnmpPort port={port} credentialProfileId={profileId} />,
      );

      expect(container.textContent).toBe(shown);
      expect(read).not.toHaveBeenCalled();
    },
  );

  test("is the profile's with the profile's credentials", async () => {
    const read: jest.Mock<Read> = profileOnPort(2161);

    render(<DeviceSnmpPort port={161} credentialProfileId={PROFILE_ID} />);

    expect(
      await screen.findByText(
        "161 with this device's own credentials, 2161 with those of Core switches",
      ),
    ).toBeInTheDocument();
    expect(read).toHaveBeenCalledWith({
      modelType: NetworkSnmpCredentialProfile,
      id: PROFILE_ID,
      select: { name: true, snmpPort: true },
    });
  });

  test.each([[161], [undefined]])(
    "is 161 with a profile on port %s",
    async (port: number | undefined) => {
      profileOnPort(port);

      const { container } = render(
        <DeviceSnmpPort port={161} credentialProfileId={PROFILE_ID} />,
      );

      await waitFor(() => {
        expect(container.textContent).toBe("161");
      });
    },
  );

  test("says why when the profile cannot be read, and guesses no port", async () => {
    jest
      .spyOn(ModelAPI, "getItem")
      .mockRejectedValue(new Error("You may not read this profile.") as never);

    const { container } = render(
      <DeviceSnmpPort port={161} credentialProfileId={PROFILE_ID} />,
    );

    expect(
      await screen.findByText("You may not read this profile."),
    ).toBeInTheDocument();
    expect(container.textContent).not.toContain("161");
  });
});
