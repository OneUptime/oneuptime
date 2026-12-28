import {
  CLOSED_PORT_NAMES,
  CLOSED_PORT_REASON_OTHER,
  CLOSED_PORT_REASONS,
  CLOSED_PORTS_CARD_DESCRIPTION,
  CLOSED_PORTS_CARD_TITLE,
} from "./SnmpTrapReceiverCopy";
import { ClosedReceiverPort } from "Common/Types/Probe/SnmpTrapReceiver";
import Alert, { AlertType } from "Common/UI/Components/Alerts/Alert";
import Card from "Common/UI/Components/Card/Card";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  ports: Array<ClosedReceiverPort>;
}

/*
 * The ports the probe's syslog receiver and flow collector cannot listen on,
 * each with the reason and what to do. Nothing while all are open.
 */
const ProbeClosedPorts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  if (props.ports.length === 0) {
    return <></>;
  }

  return (
    <Card
      title={CLOSED_PORTS_CARD_TITLE}
      description={CLOSED_PORTS_CARD_DESCRIPTION}
    >
      <div className="space-y-3" data-testid="probe-closed-ports">
        {props.ports.map((closed: ClosedReceiverPort): ReactElement => {
          const name: string = `${closed.receiver} ${closed.protocol}`;

          return (
            <Alert
              key={`${name} ${closed.port}`}
              type={AlertType.DANGER}
              strongTitle={translator.translateTemplate(
                CLOSED_PORT_NAMES[name] || "",
                { port: String(closed.port) },
              )}
              title={translator.translateTemplate(
                CLOSED_PORT_REASONS[closed.listenError] ||
                  CLOSED_PORT_REASON_OTHER,
                { code: closed.listenError },
              )}
            />
          );
        })}
      </div>
    </Card>
  );
};

export default ProbeClosedPorts;
