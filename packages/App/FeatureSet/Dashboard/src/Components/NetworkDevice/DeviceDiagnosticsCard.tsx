import {
  DeviceDiagnosticResult,
  DeviceDiagnosticWaiting,
  DeviceDiagnosticsNoProbe,
} from "./DeviceDiagnostics";
import {
  describeLatestCheckFacts,
  describeWhereDiagnosticsRun,
} from "./DeviceDiagnosticsViewModel";
import DeviceLatencyTrend from "./DeviceLatencyTrend";
import useDeviceDiagnostics, {
  DeviceDiagnosticsState,
  DiagnosticRunFacts,
} from "./useDeviceDiagnostics";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import NetworkDeviceDiagnosticType from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticType";
import ObjectID from "Common/Types/ObjectID";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import { ErrorInSentence } from "Common/UI/Components/ErrorMessage/ErrorSentence";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import Link from "Common/UI/Components/Link/Link";
import DetailListSkeleton from "Common/UI/Components/Skeleton/DetailListSkeleton";
import TranslatedSentence from "Common/UI/Components/TranslatedSentence/TranslatedSentence";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  modelId: ObjectID;
  /*
   * Whether the Ping / Traceroute buttons are offered. Decided by the page
   * from the create permission on NetworkDeviceDiagnostic, the same way the
   * topology drawer is handed the decision: hidden for a viewer, never
   * disabled with nothing honest to say. The trend and the latest check
   * are read-only and show regardless.
   */
  canRunDiagnostics: boolean;
  /*
   * Test seam, handed to useDeviceDiagnostics: the real ModelAPI reads
   * `window` at import and talks to the network.
   */
  modelAPI?: typeof ModelAPI | undefined;
}

/*
 * "Connectivity" on the device Overview (issues #3745 and #12546), right
 * under the device's health: can it be reached, how fast, and is it losing
 * packets. Ping and Traceroute sit in the card's header, where the card's
 * actions are, so they are in view as soon as the page opens. Beside the
 * past hour of ping round-trip time the device's own polls measured is the
 * latest check: the last ping or traceroute anyone ran from its probe this
 * hour - the reader's own, or a teammate's - with what it found, so a check
 * is not lost to the next page opened, nor run twice.
 *
 * Nothing is fetched here: useDeviceDiagnostics reads the device (for the
 * probe and the labels) and the latest check, so the drawer and this card
 * say "no probe assigned" the same way from the same read.
 *
 * The card ends with the way to the device's SNMP Walk page (issue #5184),
 * the third thing a probe can do for a device on demand: list every OID it
 * answers. Shown to everyone - the page itself says what the reader may do.
 */
const DeviceDiagnosticsCard: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();

  const diagnostics: DeviceDiagnosticsState = useDeviceDiagnostics({
    networkDeviceId: props.modelId,
    modelAPI: props.modelAPI,
    readsLatestCheck: true,
  });

  const snmpWalkRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.NETWORK_DEVICE_VIEW_SNMP_WALK] as Route,
    { modelId: props.modelId },
  );

  /*
   * Offered once the device is read and has a probe to run from. Both go
   * quiet while a run waits for its probe - two at once would race over
   * one result - and the one running turns into its spinner.
   */
  const canPressButtons: boolean =
    props.canRunDiagnostics &&
    !diagnostics.isDeviceLoading &&
    !diagnostics.deviceError &&
    Boolean(diagnostics.device?.probeId);

  const buttons: Array<ReactElement> | undefined = canPressButtons
    ? [
        <Button
          key="ping"
          title="Ping"
          icon={IconProp.Signal}
          buttonStyle={ButtonStyleType.NORMAL}
          dataTestId="network-device-diagnostic-ping"
          disabled={diagnostics.isRunning}
          isLoading={
            diagnostics.runningType === NetworkDeviceDiagnosticType.Ping
          }
          onClick={() => {
            diagnostics.run(NetworkDeviceDiagnosticType.Ping);
          }}
        />,
        <Button
          key="traceroute"
          title="Traceroute"
          icon={IconProp.Map}
          buttonStyle={ButtonStyleType.NORMAL}
          dataTestId="network-device-diagnostic-traceroute"
          disabled={diagnostics.isRunning}
          isLoading={
            diagnostics.runningType === NetworkDeviceDiagnosticType.Traceroute
          }
          onClick={() => {
            diagnostics.run(NetworkDeviceDiagnosticType.Traceroute);
          }}
        />,
      ]
    : undefined;

  type GetRunFactsElementFunction = (facts: DiagnosticRunFacts) => ReactElement;

  // Which check, how long ago, and who ran it: "Ping · 3 minutes ago".
  const getRunFactsElement: GetRunFactsElementFunction = (
    facts: DiagnosticRunFacts,
  ): ReactElement => {
    const words: Array<string> = describeLatestCheckFacts({
      type: facts.type,
      at: diagnostics.isRunning
        ? facts.requestedAt
        : facts.completedAt || facts.requestedAt,
      byName: facts.requestedByName,
    });

    return (
      <p
        className="text-sm text-gray-600"
        data-testid="network-device-latest-check-facts"
      >
        {words.map((word: string, index: number): ReactElement => {
          return (
            <React.Fragment key={index}>
              {index > 0 ? <InlineSeparator /> : <></>}
              {word}
            </React.Fragment>
          );
        })}
      </p>
    );
  };

  type GetLatestCheckElementFunction = () => ReactElement;

  const getLatestCheckElement: GetLatestCheckElementFunction =
    (): ReactElement => {
      if (diagnostics.isDeviceLoading || diagnostics.isLatestCheckLoading) {
        return <DetailListSkeleton fields={2} columns={1} />;
      }

      if (diagnostics.deviceError) {
        return (
          <p
            className="text-sm text-red-700"
            data-testid="network-device-diagnostics-error"
          >
            <ErrorInSentence
              message={diagnostics.deviceError}
              showWhereToLook={true}
            />
          </p>
        );
      }

      if (diagnostics.isRunning || diagnostics.outcome) {
        return (
          <>
            {diagnostics.runFacts ? (
              getRunFactsElement(diagnostics.runFacts)
            ) : (
              <></>
            )}
            {diagnostics.isRunning ? (
              <DeviceDiagnosticWaiting className="mt-3" />
            ) : (
              <></>
            )}
            {!diagnostics.isRunning && diagnostics.outcome ? (
              <DeviceDiagnosticResult
                className="mt-2"
                outcome={diagnostics.outcome}
                device={diagnostics.device}
              />
            ) : (
              <></>
            )}
          </>
        );
      }

      if (props.canRunDiagnostics && !diagnostics.device?.probeId) {
        return (
          <DeviceDiagnosticsNoProbe
            networkDeviceId={props.modelId}
            device={diagnostics.device}
          />
        );
      }

      return (
        <div data-testid="network-device-latest-check-none">
          <p className="text-sm text-gray-600">
            {translator.translateText(
              "No ping or traceroute in the past hour.",
            )}
          </p>
          {canPressButtons ? (
            <p className="mt-1 text-xs text-gray-500">
              {describeWhereDiagnosticsRun({
                probeName: diagnostics.device?.probe?.name,
                hostname: diagnostics.device?.hostname,
              })}
            </p>
          ) : (
            <></>
          )}
        </div>
      );
    };

  return (
    <Card
      title="Connectivity"
      description="Ping or traceroute this device from its probe, and see its recent round-trip time."
      buttons={buttons}
    >
      <div
        data-testid="network-device-diagnostics-card"
        className="space-y-5 [container-type:inline-size]"
      >
        {/*
         * Side by side once the card is wide enough for a ping's rows
         * beside the chart, stacked below that: the chart first, the
         * latest check under it.
         */}
        <div className="grid grid-cols-1 gap-x-8 gap-y-6 [@container(min-width:48rem)]:grid-cols-2">
          <div className="min-w-0">
            <DeviceLatencyTrend networkDeviceId={props.modelId} />
          </div>
          <section
            className="min-w-0"
            data-testid="network-device-latest-check"
            aria-busy={diagnostics.isRunning}
          >
            <h3 className="text-xs font-medium uppercase tracking-wide text-gray-500">
              {translator.translateText("Latest check")}
            </h3>
            <div className="mt-2">{getLatestCheckElement()}</div>
          </section>
        </div>
        <p
          className="border-t border-gray-100 pt-4 text-sm text-gray-600"
          data-testid="network-device-snmp-walk-link"
        >
          <TranslatedSentence
            template="See every OID this device answers with an {{walk}}."
            slots={{
              walk: (
                <Link
                  to={snmpWalkRoute}
                  className="font-medium text-indigo-600 hover:text-indigo-800"
                >
                  {translator.translateText("SNMP walk")}
                </Link>
              ),
            }}
          />
        </p>
      </div>
    </Card>
  );
};

export default DeviceDiagnosticsCard;
