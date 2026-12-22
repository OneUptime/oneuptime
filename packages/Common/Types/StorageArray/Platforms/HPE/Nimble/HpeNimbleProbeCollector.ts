import { translationKey } from "../../../../Translator";
import StorageArrayCollectionErrorCode from "../../../Collection/StorageArrayCollectionErrorCode";
import { StorageArrayProbeCollector } from "../../../Collection/StorageArrayProbeCollector";
import StorageSystem from "../../../StorageSystem";
import { HPE_NIMBLE_ID_ATTRIBUTE } from "./HpeNimbleSeries";

/*
 * HPE Alletra 6000, HPE Alletra 5000, and HPE Nimble Storage (AF, HF, CS) are
 * collected directly by a probe over the native Nimble OS REST API v1 on HTTPS
 * port 5392 (`/v1`) — no agent or sidecar exporter required.
 *
 * Nimble OS computes rolling 5-minute volume performance averages
 * (`avg_stats_last_5mins`), so polling every 5 or 10 minutes aligns with the
 * array without extra load.
 */
const HPE_NIMBLE_PROBE_COLLECTOR: StorageArrayProbeCollector = {
  storageSystem: StorageSystem.HpeNimble,
  serverProductName: "HPE Nimble OS REST API",
  serverShortName: "HPE Nimble",
  defaultPort: 5392,
  acceptedPaths: ["/", "/v1"],
  arrayIdentityAttribute: HPE_NIMBLE_ID_ATTRIBUTE,
  collectionInterval: { defaultMinutes: 5, minMinutes: 5, maxMinutes: 10 },
  docsPath: "/docs/telemetry/storage-arrays#hpe-alletra-6000-nimble",
  words: {
    connectTitle: translationKey("Connect HPE Nimble"),
    offerQuestion: translationKey(
      "Monitoring HPE Alletra 6000, 5000 or Nimble Storage?",
    ),
    listDescription: translationKey(
      "HPE Alletra 6000, Alletra 5000 and Nimble Storage arrays read over the Nimble OS REST API (port 5392) with a read-only guest account.",
    ),
    addressTitle: translationKey("Array or Group Address"),
    addressPlaceholder: "https://alletra6000.example.com:5392",
    addressDescription: translationKey(
      "The management IP or host name of the Nimble group or array. Port 5392 is used automatically when omitted.",
    ),
    usernamePlaceholder: "oneuptime",
    usernameDescription: translationKey(
      "A read-only user with the guest role (or operator). OneUptime never changes the array.",
    ),
    probeDescription: translationKey(
      "The probe that reads this array. It needs HTTPS access to port 5392 on the group management IP.",
    ),
    certificateDescription: translationKey(
      "Leave empty if the probe trusts the array's certificate. Self-signed by default: test to inspect and trust it.",
    ),
    certificateCheckHint: translationKey(
      "Check the fingerprint against the array's management certificate first, for example with cert --list or openssl s_client on port 5392.",
    ),
    testDescription: translationKey(
      "The probe logs in to the Nimble OS REST API on port 5392, reads the group and array summary, and deletes its session token. Nothing is saved.",
    ),
    namePlaceholder: translationKey("Defaults to the array's host name"),
    nameDescription: translationKey(
      "How this connection is named in OneUptime. The array group appears in Storage Arrays under its own name or serial number.",
    ),
    intervalDescription: translationKey(
      "Every 5 or 10 minutes. Nimble OS reports rolling 5-minute performance averages.",
    ),
    stepTitle: translationKey("HPE Nimble"),
    descriptionPlaceholder: translationKey(
      "HPE Alletra 6030 in the primary datacenter",
    ),
    versionLabel: translationKey("Nimble OS version"),
    collectingTitle: translationKey(
      "The probe is reading this HPE Alletra 6000 or Nimble Storage array over its REST API.",
    ),
    checkingTitle: translationKey(
      "The probe reads this HPE Nimble array with its new settings within a minute.",
    ),
    testRunningTitle: translationKey(
      "The probe is connecting to the HPE Nimble array…",
    ),
    connectionCardDescription: translationKey(
      "How the probe reaches the array's Nimble OS REST API and logs in. The password is never shown.",
    ),
    savedTestDescription: translationKey(
      "The probe logs in to the Nimble OS REST API with the saved settings and password, checks group and inventory access, and deletes its session token.",
    ),
    arraysCardDescription: translationKey(
      "The HPE Alletra 6000 or Nimble Storage group read through this connection, as the last collection found it.",
    ),
    noConnectionDescription: translationKey(
      "No connection reads this HPE Nimble array any more. Connect its REST API address, or check the connection that read it.",
    ),
  },
  errorAdvice: {
    [StorageArrayCollectionErrorCode.ConnectionRefused]: {
      title: translationKey("The array refused the connection."),
      nextStep: translationKey(
        "Check that the address points at the group management IP and that port 5392 is reachable from the probe.",
      ),
    },
    [StorageArrayCollectionErrorCode.NotManagementServer]: {
      title: translationKey(
        "This address is not an HPE Nimble OS REST API endpoint.",
      ),
      nextStep: translationKey(
        "Enter the group management address serving /v1 on port 5392. For HPE 3PAR, Primera or Alletra 9000, choose the HPE 3PAR / Primera / Alletra platform instead.",
      ),
    },
    [StorageArrayCollectionErrorCode.UnsupportedVersion]: {
      title: translationKey(
        "This Nimble OS version is older than OneUptime reads.",
      ),
      nextStep: translationKey(
        "Use Nimble OS 5.0 or later (including HPE Alletra 6000 and Alletra 5000 OS 6.x) with the REST API enabled on port 5392.",
      ),
    },
    [StorageArrayCollectionErrorCode.MissingRole]: {
      title: translationKey("The account may not read this array."),
      nextStep: translationKey(
        "Assign the user the built-in guest role (or operator) in Nimble OS Administration > Security > Users.",
      ),
    },
    [StorageArrayCollectionErrorCode.NoArrays]: {
      title: translationKey("The array group returned no member arrays."),
      nextStep: translationKey(
        "Check that the user has the guest role and that GET /v1/arrays/detail returns the group's arrays.",
      ),
    },
    [StorageArrayCollectionErrorCode.PayloadTooLarge]: {
      title: translationKey(
        "This array's telemetry is too large to send in one upload.",
      ),
      nextStep: translationKey(
        "Check the probe's logs to see which endpoint returned an unusually large inventory.",
      ),
    },
  },
};

export default HPE_NIMBLE_PROBE_COLLECTOR;
