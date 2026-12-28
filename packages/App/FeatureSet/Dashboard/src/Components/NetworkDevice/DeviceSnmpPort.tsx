import NetworkSnmpCredentialProfile from "Common/Models/DatabaseModels/NetworkSnmpCredentialProfile";
import ObjectID from "Common/Types/ObjectID";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";

/*
 * SNMP's usual port. A device and a credential profile that were given none
 * are saved with it, so on a device it leaves the port to the profile.
 */
const SNMP_PORT: number = 161;

export interface ComponentProps {
  // The port saved on the device.
  port: number | undefined;
  // The credential profile of the device, or without one its site's.
  credentialProfileId: ObjectID | undefined;
}

/*
 * The UDP port a device is read on over SNMP (issue #20657). A page cannot
 * tell whether a device has credentials of its own, so where the profile's
 * port differs it says both.
 */
const DeviceSnmpPort: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [profile, setProfile] = useState<NetworkSnmpCredentialProfile | null>(
    null,
  );
  const [error, setError] = useState<string>("");

  const port: number = props.port || SNMP_PORT;
  const profileId: string | undefined =
    port === SNMP_PORT ? props.credentialProfileId?.toString() : undefined;

  useEffect(() => {
    let isOutdated: boolean = false;

    setProfile(null);
    setError("");

    if (profileId) {
      ModelAPI.getItem<NetworkSnmpCredentialProfile>({
        modelType: NetworkSnmpCredentialProfile,
        id: new ObjectID(profileId),
        select: {
          name: true,
          snmpPort: true,
        },
      })
        .then((item: NetworkSnmpCredentialProfile | null) => {
          if (!isOutdated) {
            setProfile(item);
          }
        })
        .catch((err: Error) => {
          if (!isOutdated) {
            setError(API.getFriendlyMessage(err));
          }
        });
    }

    return () => {
      isOutdated = true;
    };
  }, [profileId]);

  if (!profileId) {
    return <span>{port}</span>;
  }

  if (error) {
    return (
      <span className="text-sm text-gray-500">
        <ErrorInSentence message={error} showWhereToLook={true} />
      </span>
    );
  }

  if (!profile) {
    return <></>;
  }

  if (!profile.snmpPort || profile.snmpPort === SNMP_PORT) {
    return <span>{SNMP_PORT}</span>;
  }

  return (
    <span>
      {translator.translateTemplate(
        "161 with this device's own credentials, {{port}} with those of {{profile}}",
        {
          port: profile.snmpPort.toString(),
          profile: profile.name || "",
        },
      )}
    </span>
  );
};

export default DeviceSnmpPort;
