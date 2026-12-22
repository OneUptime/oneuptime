import StorageArrayCollectionErrorCode from "./StorageArrayCollectionErrorCode";

/*
 * ONE PLATFORM A PROBE COLLECTS (#11004): what its management server is
 * called, where it listens, how often it is read, and the words of its
 * Connect form. The poller itself lives in the probe
 * (packages/Probe/Utils/StorageArray/<Vendor>/<Product>); this is what the
 * server and the dashboard need to know of it.
 *
 * Every word a person reads is an English translation key (translationKey),
 * found by the Dashboard's i18n:extract where the platform's folder is a
 * source root (Common/Types/StorageArray/Platforms).
 */
export interface StorageArrayProbeErrorAdvice {
  title: string;
  nextStep: string;
}

export interface StorageArrayProbeCollector {
  // The platform: its StorageArrayPlatform.storageSystem.
  storageSystem: string;
  // The management server's product: "Unisphere for PowerMax".
  serverProductName: string;
  // How a sentence names one: "Unisphere".
  serverShortName: string;
  // The port the REST API listens on when the address names none.
  defaultPort: number;
  /*
   * The paths a browser shows for the server, accepted in an address and
   * dropped: a person pastes what their browser shows.
   */
  acceptedPaths: ReadonlyArray<string>;
  /*
   * The resource attribute of each array's batch that carries the array's
   * own identifier (a PowerMax's Symmetrix ID, an HPE array's serial number).
   * The server finds the array's row by it (StorageArray.systemId) and names
   * the batch after that row, so an array renamed in OneUptime stays the same
   * array.
   */
  arrayIdentityAttribute: string;
  /*
   * How often a probe reads it, in minutes. The upper bound stays under the
   * inventory's 15-minute stale window
   * (StorageArrayResourceService.getStaleThresholdMinutes).
   */
  collectionInterval: {
    defaultMinutes: number;
    minMinutes: number;
    maxMinutes: number;
  };
  // Where the docs explain it.
  docsPath: string;
  words: {
    // The Connect button and form: "Connect Unisphere".
    connectTitle: string;
    /*
     * The question the Storage Arrays list asks before its Connect link,
     * for someone about to install the agent instead: "Monitoring Dell
     * PowerMax?"
     */
    offerQuestion: string;
    // The list of connections, one line: what they are for.
    listDescription: string;
    addressTitle: string;
    addressPlaceholder: string;
    addressDescription: string;
    usernamePlaceholder: string;
    usernameDescription: string;
    probeDescription: string;
    certificateDescription: string;
    // How to check a fingerprint before trusting it.
    certificateCheckHint: string;
    testDescription: string;
    namePlaceholder: string;
    nameDescription: string;
    intervalDescription: string;
    // Step 1 title in the Connect / Edit form ("Unisphere", "HPE Array").
    stepTitle?: string | undefined;
    // Placeholder for the optional Description field under More fields.
    descriptionPlaceholder?: string | undefined;
    // Label for the server/API version shown on the Data Collection card.
    versionLabel?: string | undefined;
    // Headline on Data Collection while collecting successfully.
    collectingTitle?: string | undefined;
    // Headline on Data Collection before the probe finishes its first collection.
    checkingTitle?: string | undefined;
    // Headline while a connection test is running on the probe.
    testRunningTitle?: string | undefined;
    // Description of the Connection detail card on ConnectionView.
    connectionCardDescription?: string | undefined;
    // Description of the Test Connection modal on ConnectionView.
    savedTestDescription?: string | undefined;
    // Description of the Arrays card on ConnectionView.
    arraysCardDescription?: string | undefined;
    // Description on StorageArrayCollectedByCard when no connection lists this array.
    noConnectionDescription?: string | undefined;
  };
  /*
   * Platform-specific wording for connection/collection error codes where the
   * generic advice would name another vendor's port, API or role.
   */
  errorAdvice?:
    | Partial<
        Record<StorageArrayCollectionErrorCode, StorageArrayProbeErrorAdvice>
      >
    | undefined;
}
