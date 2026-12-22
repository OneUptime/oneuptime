import { translationKey } from "../../../../Translator";
import StorageArrayCollectionErrorCode from "../../../Collection/StorageArrayCollectionErrorCode";
import { StorageArrayProbeCollector } from "../../../Collection/StorageArrayProbeCollector";
import StorageSystem from "../../../StorageSystem";
import { HPE_WSAPI_SERIAL_ATTRIBUTE } from "./HpeWsapiSeries";

/*
 * HPE 3PAR StoreServ, HPE Primera, and HPE Alletra 9000 (plus Alletra Storage
 * MP with WSAPI enabled) are collected directly by a probe over HPE's native
 * Web Services API (WSAPI v1, `/api/v1`) — no agent or sidecar exporter
 * required.
 *
 * Primera and Alletra 9000 serve WSAPI over HTTPS on port 443 by default;
 * 3PAR StoreServ serves WSAPI over HTTPS on port 8080 by default (specify
 * `:8080` in the address). System Reporter writes 5-minute high-resolution
 * samples, so polling every 5 or 10 minutes matches the array cleanly.
 */
const HPE_WSAPI_PROBE_COLLECTOR: StorageArrayProbeCollector = {
  storageSystem: StorageSystem.Hpe3par,
  serverProductName: "HPE WSAPI",
  serverShortName: "HPE Array",
  defaultPort: 443,
  acceptedPaths: ["/", "/api", "/api/v1"],
  arrayIdentityAttribute: HPE_WSAPI_SERIAL_ATTRIBUTE,
  collectionInterval: { defaultMinutes: 5, minMinutes: 5, maxMinutes: 10 },
  docsPath: "/docs/telemetry/storage-arrays#hpe-3par-primera-alletra",
  words: {
    connectTitle: translationKey("Connect HPE Array"),
    offerQuestion: translationKey("Monitoring HPE 3PAR, Primera or Alletra?"),
    listDescription: translationKey(
      "HPE 3PAR, Primera and Alletra 9000 arrays read over WSAPI by a probe with a read-only browse account.",
    ),
    addressTitle: translationKey("Array Address"),
    addressPlaceholder: "https://alletra.example.com",
    addressDescription: translationKey(
      "The array's management address. Port 443 on Primera and Alletra 9000, or add :8080 for 3PAR StoreServ.",
    ),
    usernamePlaceholder: "oneuptime",
    usernameDescription: translationKey(
      "A read-only user with the browse role. OneUptime never changes the array.",
    ),
    probeDescription: translationKey(
      "The probe that reads this array. It needs HTTPS access to the array's WSAPI port (443 or 8080).",
    ),
    certificateDescription: translationKey(
      "Leave empty if the probe trusts the array's certificate. Self-signed by default: test to inspect and trust it.",
    ),
    certificateCheckHint: translationKey(
      "Check the fingerprint against the array's WSAPI certificate first, for example with showcert or openssl s_client.",
    ),
    testDescription: translationKey(
      "The probe logs in to WSAPI with these settings, checks inventory and System Reporter access, and logs out. Nothing is saved.",
    ),
    namePlaceholder: translationKey("Defaults to the array's host name"),
    nameDescription: translationKey(
      "How this connection is named in OneUptime. The array appears in Storage Arrays under its own name or serial number.",
    ),
    intervalDescription: translationKey(
      "Every 5 or 10 minutes. System Reporter writes 5-minute high-resolution samples.",
    ),
    stepTitle: translationKey("HPE Array"),
    descriptionPlaceholder: translationKey(
      "HPE Alletra 9000 in the primary datacenter",
    ),
    versionLabel: translationKey("WSAPI version"),
    collectingTitle: translationKey(
      "The probe is reading this HPE storage array over WSAPI.",
    ),
    checkingTitle: translationKey(
      "The probe reads this HPE array with its new settings within a minute.",
    ),
    testRunningTitle: translationKey(
      "The probe is connecting to the HPE array…",
    ),
    connectionCardDescription: translationKey(
      "How the probe reaches the array's WSAPI and logs in. The password is never shown.",
    ),
    savedTestDescription: translationKey(
      "The probe logs in to WSAPI with the saved settings and password, checks inventory and System Reporter access, and logs out.",
    ),
    arraysCardDescription: translationKey(
      "The HPE storage array read through this WSAPI connection, as the last collection found it.",
    ),
    noConnectionDescription: translationKey(
      "No connection reads this HPE array any more. Connect its WSAPI address, or check the connection that read it.",
    ),
  },
  errorAdvice: {
    [StorageArrayCollectionErrorCode.ConnectionRefused]: {
      title: translationKey("The array refused the connection."),
      nextStep: translationKey(
        "Check the port (443 on Primera and Alletra 9000, 8080 on 3PAR StoreServ) and verify WSAPI is enabled (showwsapi).",
      ),
    },
    [StorageArrayCollectionErrorCode.NotManagementServer]: {
      title: translationKey("This address is not an HPE WSAPI endpoint."),
      nextStep: translationKey(
        "Enter the management address serving /api/v1 (port 443 on Primera/Alletra 9000, port 8080 on 3PAR). For Alletra 6000, 5000 or Nimble Storage, choose the HPE Alletra 6000 / Nimble platform instead.",
      ),
    },
    [StorageArrayCollectionErrorCode.UnsupportedVersion]: {
      title: translationKey(
        "This WSAPI version is older than OneUptime reads.",
      ),
      nextStep: translationKey(
        "Use HPE 3PAR OS 3.2.2 or later, HPE Primera OS 4.x, or HPE Alletra 9000 OS 9.x with WSAPI v1 enabled.",
      ),
    },
    [StorageArrayCollectionErrorCode.MissingRole]: {
      title: translationKey("The account may not read this array."),
      nextStep: translationKey(
        "Assign the user the built-in browse role across all domains so OneUptime can read system, capacity and inventory.",
      ),
    },
    [StorageArrayCollectionErrorCode.NoArrays]: {
      title: translationKey("The array returned no system identity."),
      nextStep: translationKey(
        "Check that the user has the browse role and that GET /api/v1/system returns the array's system details.",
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

export default HPE_WSAPI_PROBE_COLLECTOR;
