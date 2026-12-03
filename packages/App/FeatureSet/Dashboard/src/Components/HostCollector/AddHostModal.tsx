import React, { FunctionComponent, ReactElement } from "react";
import Modal, { ModalWidth } from "Common/UI/Components/Modal/Modal";
import Host from "Common/Models/DatabaseModels/Host";
import { MonitorRecommendationResourceType } from "Common/Types/Monitor/Recommendation/MonitorRecommendationTypes";
import FleetBaselineAlertsPanel from "../Recommendations/FleetBaselineAlertsPanel";
import AddHostGuide from "./AddHostGuide";

/*
 * Add Host on the Hosts list: the one-command guide in a dialog, without
 * the guide's own card - the dialog's title says what it is for. Closing it
 * leaves the list, which shows the new host once it has connected, and its
 * health and readings once its first data has arrived.
 */

export interface ComponentProps {
  onClose: () => void;
  // The host's collector registered: it is in the project from now on.
  onHostConnected?: ((host: Host) => void) | undefined;
  // Its first data arrived: its health and readings are in.
  onHostReporting?: ((host: Host) => void) | undefined;
}

const AddHostModal: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <Modal
      title="Add Host"
      description="Run one command on the host. It installs the OpenTelemetry Collector, and OneUptime keeps its config up to date: no config.yaml to write."
      modalWidth={ModalWidth.Large}
      onClose={props.onClose}
      closeButtonText="Done"
    >
      <div data-testid="add-host-modal">
        <AddHostGuide
          isBare={true}
          onHostConnected={props.onHostConnected}
          onHostReporting={props.onHostReporting}
        />
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.Host}
        />
      </div>
    </Modal>
  );
};

export default AddHostModal;
