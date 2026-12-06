import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ProbeKeyRefusalUtil, {
  PROBE_KEY_REFUSAL_ROUTE,
  ProbeKeyRefusal,
  ProbeKeyRefusalReason,
} from "Common/Types/Probe/ProbeKeyRefusal";
import { translationKey } from "Common/Types/Translator";
import { APP_API_URL } from "Common/UI/Config";
import useVisibilityAwareInterval from "Common/UI/Hooks/useVisibilityAwareInterval";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";

/*
 * WHY A CUSTOM PROBE IS REFUSED, UNDER ITS CONNECTION STATUS (#12958).
 *
 * The commonest reason a probe never connects, or stops after Reset Probe
 * Key, is a key that does not match - and its page said only Disconnected,
 * while the reason was in the probe's own log. OneUptime now writes down
 * the last refusal of each probe for 24 hours (GET /probe/:id/key-refusal,
 * Types/Probe/ProbeKeyRefusal), and the page says: refused when, from which
 * address, for a wrong key - or for the key from before its key was reset,
 * and when it was reset - with the release the probe said it runs, and
 * what to do. Shown while the probe is not connected, or when it was
 * refused since it last checked in: a copy of it still sending an old key.
 */

export const PROBE_KEY_REFUSAL_TEST_ID: string = "probe-key-refusal";

// How often an open page asks again.
export const PROBE_KEY_REFUSAL_REFRESH_MS: number = 30 * 1000;

export const getProbeKeyRefusalRoute: (probeId: string) => string = (
  probeId: string,
): string => {
  return `/probe/${probeId}${PROBE_KEY_REFUSAL_ROUTE}`;
};

export const PROBE_KEY_REFUSAL_COPY: {
  refusedFrom: string;
  refused: string;
  keyReset: string;
  version: string;
  fix: string;
} = {
  refusedFrom: translationKey(
    "Refused at {{time}} from {{address}}: the key it sent is not this probe's key.",
  ),
  refused: translationKey(
    "Refused at {{time}}: the key it sent is not this probe's key.",
  ),
  keyReset: translationKey(
    "This probe's key was reset at {{time}}, and the probe still sends the key it had before.",
  ),
  version: translationKey("The probe said it runs {{version}}."),
  fix: translationKey(
    "Set the key under Probe Key on this page as PROBE_KEY on the probe, and restart it.",
  ),
};

// The probe's last refusal, or none when the server could not say.
export const fetchProbeKeyRefusal: (
  probeId: string,
) => Promise<ProbeKeyRefusal | null> = async (
  probeId: string,
): Promise<ProbeKeyRefusal | null> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromURL(APP_API_URL).addRoute(
          getProbeKeyRefusalRoute(probeId),
        ),
        headers: ModelAPI.getCommonHeaders(),
      });

    if (response instanceof HTTPErrorResponse || response.isFailure()) {
      return null;
    }

    return ProbeKeyRefusalUtil.fromAnswer(response.data);
  } catch {
    return null;
  }
};

/*
 * Whether the page says it: while the probe is not connected, or when it
 * was refused after it last checked in.
 */
export const isProbeKeyRefusalShown: (data: {
  refusal: ProbeKeyRefusal;
  probe: Probe;
}) => boolean = (data: { refusal: ProbeKeyRefusal; probe: Probe }): boolean => {
  if (data.probe.connectionStatus !== ProbeConnectionStatus.Connected) {
    return true;
  }

  if (!data.probe.lastAlive) {
    return true;
  }

  return (
    new Date(data.refusal.refusedAt).getTime() >
    new Date(data.probe.lastAlive).getTime()
  );
};

export interface ComponentProps {
  probeId: ObjectID;
  probe: Probe;
}

const ProbeKeyRefusalElement: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [refusal, setRefusal] = useState<ProbeKeyRefusal | null>(null);
  const probeId: string = props.probeId.toString();
  // The probe the page shows: an answer that lands after it moved on, or closed, is dropped.
  const shownProbeIdRef: MutableRefObject<string | null> = useRef<
    string | null
  >(probeId);

  const read: () => Promise<void> = async (): Promise<void> => {
    const askedFor: string = probeId;
    let answer: ProbeKeyRefusal | null = null;

    try {
      answer = await fetchProbeKeyRefusal(askedFor);
    } catch {
      answer = null;
    }

    if (shownProbeIdRef.current === askedFor) {
      setRefusal(answer);
    }
  };

  useEffect(() => {
    shownProbeIdRef.current = probeId;
    void read();

    return () => {
      shownProbeIdRef.current = null;
    };
  }, [probeId]);

  /*
   * Asked again while the page is shown, so a probe started with a
   * mistyped key shows here within a minute of its first attempt; paused
   * while the tab is hidden (useVisibilityAwareInterval, #12692).
   */
  useVisibilityAwareInterval(read, PROBE_KEY_REFUSAL_REFRESH_MS);

  if (!refusal || !isProbeKeyRefusalShown({ refusal, probe: props.probe })) {
    return <></>;
  }

  const time: (iso: string) => string = (iso: string): string => {
    return OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
      new Date(iso),
    );
  };

  return (
    <div className="space-y-1" data-testid={PROBE_KEY_REFUSAL_TEST_ID}>
      <p className="break-words text-sm text-gray-700">
        {refusal.clientAddress
          ? translator.translateTemplate(PROBE_KEY_REFUSAL_COPY.refusedFrom, {
              time: time(refusal.refusedAt),
              address: refusal.clientAddress,
            })
          : translator.translateTemplate(PROBE_KEY_REFUSAL_COPY.refused, {
              time: time(refusal.refusedAt),
            })}
      </p>
      {refusal.reason === ProbeKeyRefusalReason.KeyReset &&
      refusal.keyResetAt ? (
        <p
          className="break-words text-sm text-gray-700"
          data-testid={`${PROBE_KEY_REFUSAL_TEST_ID}-key-reset`}
        >
          {translator.translateTemplate(PROBE_KEY_REFUSAL_COPY.keyReset, {
            time: time(refusal.keyResetAt),
          })}
        </p>
      ) : (
        <></>
      )}
      {refusal.sentVersion ? (
        <p className="break-words text-sm text-gray-600">
          {translator.translateTemplate(PROBE_KEY_REFUSAL_COPY.version, {
            version: refusal.sentVersion,
          })}
        </p>
      ) : (
        <></>
      )}
      <p className="break-words text-sm text-gray-600">
        {translator.translateText(PROBE_KEY_REFUSAL_COPY.fix)}
      </p>
    </div>
  );
};

export default ProbeKeyRefusalElement;
