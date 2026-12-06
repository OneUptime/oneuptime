import { CustomDomainCertificateStatus } from "Common/Types/CustomDomain/CustomDomainVerification";
import { CustomDomainCertificate } from "Common/Types/CustomDomain/CustomDomainCertificates";
import UploadedCertificateStageUtil, {
  UploadedCertificateStage,
} from "Common/Types/CustomDomain/UploadedCertificateStage";
import Protocol from "Common/Types/API/Protocol";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The Custom Domains pages - a status page's (Status Pages -> a page ->
 * Branding -> Custom Domains), a dashboard's (Dashboards -> a dashboard ->
 * Branding -> Custom Domains) and a form's (Forms -> a form -> Custom
 * Domains) - and the DNS Setup dialog they open. All three are one table
 * (CustomDomainsTable), so the same job reads and works the same on each.
 *
 * Putting a status page on your own domain used to take four actions in two
 * places: verify the domain in Project Settings, add the custom domain in two
 * steps, find "Add CNAME" (which added nothing - it showed the record and
 * had a Verify CNAME button), then find "Order Free SSL" while the Status
 * column said "Action Required: Please order SSL certificate." - for an
 * order the 15-minute worker placed on its own anyway. Dashboards kept that
 * flow, and their own wording, after status pages lost it.
 *
 * Now Add Custom Domain asks for the address people will open, and the DNS
 * Setup dialog opens on the new domain with the record to add - with the
 * project domain's TXT record too, verified right there, when the project
 * has not verified it yet (AddCustomDomainModal). Each record says what
 * Check now looked up and what came back (DnsRecordCheckWords). Check now verifies it, and the free certificate is ordered the
 * moment the record is found; without a click the 15-minute sweeps do both.
 * Nothing on either page asks anyone to order a certificate.
 *
 * What the domain row cannot say - the certificate's expiry, and why the
 * last order failed - comes from the certificates route
 * (CustomDomainCertificates). With it the Status column says when an order
 * keeps failing, and why, where it used to say "Issuing" for good; when a
 * certificate has expired; and when a renewal failed.
 *
 * Kept free of React - and of Common/UI/Config - so the pages, the dialog
 * and App/Tests read these exact strings. Every sentence is wrapped in
 * translationKey() so npm run i18n:extract finds it, and is translated in
 * the Dashboard locale files.
 */

/*
 * What the installation does for every custom domain: whether it issues free
 * certificates - only with a Let's Encrypt account key, which a self-hosted
 * installation that ends TLS at its own proxy often has none of (the browser
 * is told whether there is one: Common/UI/Config
 * CUSTOM_DOMAIN_FREE_CERTIFICATES) - and the protocol it is reached over,
 * which is what a domain it issues no certificate for is opened with, as
 * the server links to it (StatusPageService.getUsableCustomDomain, rule 3).
 */
export interface CustomDomainInstallation {
  issuesFreeCertificates: boolean;
  protocol: Protocol;
}

// What every installation was taken to be before it said: one that issues them.
export const FREE_CERTIFICATE_INSTALLATION: CustomDomainInstallation = {
  issuesFreeCertificates: true,
  protocol: Protocol.HTTPS,
};

// Where a custom domain is on its way to being served over HTTPS.
export enum CustomDomainState {
  // The CNAME record is not found yet: the one step only its owner can take.
  WaitingForDns = "WaitingForDns",
  // Verified, and served with the certificate its owner uploaded.
  UsesUploadedCertificate = "UsesUploadedCertificate",
  /*
   * Served with its uploaded certificate, which expires within 30 days
   * (#12972, UploadedCertificateStage): its owner uploads a renewed one.
   */
  UploadedCertificateExpiring = "UploadedCertificateExpiring",
  // Its uploaded certificate has expired: browsers refuse it.
  UploadedCertificateExpired = "UploadedCertificateExpired",
  // Verified; the free certificate is being ordered or written out.
  IssuingCertificate = "IssuingCertificate",
  // Verified, no certificate yet, and the last order failed.
  CertificateFailed = "CertificateFailed",
  // Its certificate has expired: its renewals have been failing.
  CertificateExpired = "CertificateExpired",
  // The domain serves its free certificate, which renews on its own.
  CertificateIssued = "CertificateIssued",
  // It serves its free certificate, but the last renewal failed.
  RenewalFailed = "RenewalFailed",
  /*
   * Verified, on an installation that issues no free certificates: its HTTPS
   * is the installation's own proxy's, or a certificate its owner uploads.
   * There is nothing to wait for, so it is live, as the server holds it.
   */
  VerifiedWithoutFreeCertificate = "VerifiedWithoutFreeCertificate",
}

export interface CustomDomainStateInput {
  isCnameVerified?: boolean | undefined;
  isCustomCertificate?: boolean | undefined;
  isSslOrdered?: boolean | undefined;
  isSslProvisioned?: boolean | undefined;
  // When its uploaded certificate expires; unknown for one not read.
  customCertificateExpiresAt?: Date | string | null | undefined;
}

/*
 * Where a domain is, from its own row and - when the page has it - its
 * certificate. Without the certificate (not loaded yet, or the request
 * failed) the row alone decides, as it always did. On an installation that
 * issues no free certificates, a verified domain has none to wait for: it
 * used to read "Issuing a free certificate" for ever.
 */
export const getCustomDomainState: (
  domain: CustomDomainStateInput,
  certificate?: CustomDomainCertificate | undefined,
  now?: Date | undefined,
  installation?: CustomDomainInstallation | undefined,
) => CustomDomainState = (
  domain: CustomDomainStateInput,
  certificate?: CustomDomainCertificate | undefined,
  now?: Date | undefined,
  installation?: CustomDomainInstallation | undefined,
): CustomDomainState => {
  if (!domain.isCnameVerified) {
    return CustomDomainState.WaitingForDns;
  }

  if (domain.isCustomCertificate) {
    // How close its certificate is to expiring (#12972).
    const stage: UploadedCertificateStage | null =
      UploadedCertificateStageUtil.stageOf(
        domain.customCertificateExpiresAt,
        now || new Date(),
      );

    if (stage === UploadedCertificateStage.Expired) {
      return CustomDomainState.UploadedCertificateExpired;
    }

    if (
      stage === UploadedCertificateStage.ExpiresSoon ||
      stage === UploadedCertificateStage.ExpiresThisWeek
    ) {
      return CustomDomainState.UploadedCertificateExpiring;
    }

    return CustomDomainState.UsesUploadedCertificate;
  }

  if (!(installation || FREE_CERTIFICATE_INSTALLATION).issuesFreeCertificates) {
    return CustomDomainState.VerifiedWithoutFreeCertificate;
  }

  if (certificate) {
    const expiresAt: Date | undefined = certificate.expiresAt;

    /*
     * No certificate in the table: nothing is issued, whatever the
     * provisioning flag last said - "Certificate issued" is only ever for a
     * certificate that exists and has not expired.
     */
    if (!expiresAt) {
      return certificate.lastOrderError
        ? CustomDomainState.CertificateFailed
        : CustomDomainState.IssuingCertificate;
    }

    if (expiresAt.getTime() <= (now || new Date()).getTime()) {
      return CustomDomainState.CertificateExpired;
    }

    if (certificate.lastOrderError && domain.isSslProvisioned) {
      return CustomDomainState.RenewalFailed;
    }
  }

  /*
   * Ordered or not, the owner has nothing to do: the order happens on its
   * own, and an ordered certificate is served within 15 minutes, when nginx
   * next writes certificates to disk. "Usually" because with a backlog the
   * capped order sweeps can take a run or two longer.
   */
  if (!domain.isSslProvisioned) {
    return CustomDomainState.IssuingCertificate;
  }

  return CustomDomainState.CertificateIssued;
};

/*
 * The reason the last order failed, to show under the state, for the states
 * that are about a failure.
 */
export const getCustomDomainCertificateError: (
  state: CustomDomainState,
  certificate?: CustomDomainCertificate | undefined,
) => string | undefined = (
  state: CustomDomainState,
  certificate?: CustomDomainCertificate | undefined,
): string | undefined => {
  if (
    state !== CustomDomainState.CertificateFailed &&
    state !== CustomDomainState.CertificateExpired &&
    state !== CustomDomainState.RenewalFailed
  ) {
    return undefined;
  }

  return certificate?.lastOrderError || undefined;
};

/*
 * Whether the domain's row offers DNS Setup, the dialog whose Check now
 * verifies the record and orders the certificate: until the record is
 * verified, and on a domain whose free certificate is not in place - not
 * ordered yet, an order that keeps failing, or one that has expired. On an
 * installation that issues no free certificates, a verified domain has no
 * certificate to order: nothing is left to set up.
 */
export const isCustomDomainDnsSetupAvailable: (
  domain: CustomDomainStateInput,
  certificate?: CustomDomainCertificate | undefined,
  now?: Date | undefined,
  installation?: CustomDomainInstallation | undefined,
) => boolean = (
  domain: CustomDomainStateInput,
  certificate?: CustomDomainCertificate | undefined,
  now?: Date | undefined,
  installation?: CustomDomainInstallation | undefined,
): boolean => {
  if (!domain.isCnameVerified) {
    return true;
  }

  if (domain.isCustomCertificate) {
    return false;
  }

  if (!(installation || FREE_CERTIFICATE_INSTALLATION).issuesFreeCertificates) {
    return false;
  }

  if (!domain.isSslOrdered) {
    return true;
  }

  const state: CustomDomainState = getCustomDomainState(
    domain,
    certificate,
    now,
  );

  return (
    state === CustomDomainState.CertificateFailed ||
    state === CustomDomainState.CertificateExpired
  );
};

// The Status column, one whole sentence per state.
export const CUSTOM_DOMAIN_STATUS: Record<CustomDomainState, string> = {
  [CustomDomainState.WaitingForDns]: translationKey(
    "Waiting for DNS: add the CNAME record.",
  ),
  [CustomDomainState.UsesUploadedCertificate]: translationKey(
    "Uses your uploaded certificate.",
  ),
  [CustomDomainState.UploadedCertificateExpiring]: translationKey(
    "Uploaded certificate expires soon. Upload a renewed one.",
  ),
  [CustomDomainState.UploadedCertificateExpired]: translationKey(
    "Uploaded certificate expired. Upload a renewed one.",
  ),
  [CustomDomainState.IssuingCertificate]: translationKey(
    "Issuing a free certificate, usually within 15 minutes.",
  ),
  [CustomDomainState.CertificateFailed]: translationKey(
    "Could not issue a free certificate yet. We keep trying.",
  ),
  [CustomDomainState.CertificateExpired]: translationKey(
    "Certificate expired. We keep trying to renew it.",
  ),
  [CustomDomainState.CertificateIssued]: translationKey(
    "Certificate issued, renews automatically.",
  ),
  [CustomDomainState.RenewalFailed]: translationKey(
    "Certificate issued, but renewing it failed. We keep trying.",
  ),
  /*
   * As short as the other states, beside "Uses your uploaded certificate.":
   * the whole sentence - why, and what to do - is DNS Setup's once Check
   * now has verified the domain (dnsSetupVerifiedWithoutFreeCertificate),
   * and it ran out of the Status column mid-word.
   */
  [CustomDomainState.VerifiedWithoutFreeCertificate]: translationKey(
    "Verified. Uses your own proxy's HTTPS.",
  ),
};

/*
 * What the DNS Setup dialog says once Check now has found the record, by
 * what happens to the domain's certificate next.
 */
export const CUSTOM_DOMAIN_VERIFIED_NEXT: Record<
  CustomDomainCertificateStatus,
  string
> = {
  [CustomDomainCertificateStatus.Issuing]: translationKey(
    "We are issuing a free SSL certificate for {{domain}}. It is usually live within 15 minutes.",
  ),
  [CustomDomainCertificateStatus.Issued]: translationKey(
    "{{domain}} already has its free SSL certificate, and we renew it automatically.",
  ),
  [CustomDomainCertificateStatus.Uploaded]: translationKey(
    "{{domain}} is served with the certificate you uploaded.",
  ),
  /*
   * "We keep trying" rather than a timing: the order of a domain that keeps
   * failing is retried less and less often (CertificateOrderFailures), so
   * that one failing domain does not spend an order of the installation's
   * shared Let's Encrypt account every 15 minutes.
   */
  [CustomDomainCertificateStatus.Failed]: translationKey(
    "We could not issue a free SSL certificate for {{domain}} yet. We keep trying automatically.",
  ),
};

// What every kind of custom domain says alike.
export const CustomDomainCopy: {
  // Where the installation has no CNAME record for this kind of domain.
  cardDescriptionNotEnabled: string;
  // Under the folded Advanced section's title.
  advancedSummaryFreeCertificate: string;
  advancedSummaryUploadedCertificate: string;
  // The same, on an installation that issues no free certificates.
  advancedSummaryWithoutFreeCertificate: string;
  dnsSetupTitle: string;
  dnsSetupRecordType: string;
  dnsSetupRecordName: string;
  dnsSetupRecordValue: string;
  dnsSetupCopyRecordType: string;
  dnsSetupCopyRecordName: string;
  dnsSetupCopyRecordValue: string;
  dnsSetupRootDomain: string;
  dnsSetupWhatHappensNext: string;
  dnsSetupWhatHappensNextUploaded: string;
  // On an installation that issues no free certificates: no order to wait for.
  dnsSetupWhatHappensNextWithoutFreeCertificate: string;
  /*
   * DNS Setup once Check now has verified a domain on an installation that
   * issues no free certificates: under "Your CNAME record is verified.", so
   * it does not say "Verified." again.
   */
  dnsSetupVerifiedWithoutFreeCertificate: string;
  // DNS Setup on a verified domain whose free certificate is not issued yet.
  dnsSetupVerifiedNotIssued: string;
  // DNS Setup on a verified domain whose free certificate has expired.
  dnsSetupVerifiedExpired: string;
  dnsSetupCheckNow: string;
  dnsSetupClose: string;
  dnsSetupDone: string;
  dnsSetupVerified: string;
  // The Reissue SSL dialog's second paragraph.
  reissueRateLimit: string;
  // Add Custom Domain: one field, the address people will open.
  addTitle: string;
  addAddressTitle: string;
  addAddressDescription: string;
  addSubmit: string;
  /*
   * The address is on no domain of the project, and the person may not add
   * one: who can, and where.
   */
  addNeedsDomainPermission: string;
  // DNS Setup, over each record: what the record is for.
  dnsSetupTxtPurpose: string;
  dnsSetupCnamePurpose: string;
  // When the records were last looked up.
  dnsSetupCheckedAt: string;
  /*
   * What happens next while the project's domain waits for its TXT
   * record: nothing checks it on its own, so the person checks.
   */
  dnsSetupWhatHappensNextTwoRecords: string;
  /*
   * Project Settings -> Domains -> Verify Domain, over the domain's TXT
   * record: the same record DNS Setup draws, which nothing checks on its
   * own there either.
   */
  verifyDomainIntro: string;
  /*
   * The card's link to its kind's step-by-step guide, after its
   * description: the words a guided setup links its guide with.
   */
  guideLink: string;
} = {
  cardDescriptionNotEnabled: translationKey(
    "Custom Domains not enabled for this OneUptime installation. Please contact your server admin to enable this feature.",
  ),
  advancedSummaryFreeCertificate: translationKey(
    "We issue a free SSL certificate for this domain and renew it automatically.",
  ),
  advancedSummaryUploadedCertificate: translationKey(
    "Uses the certificate you upload.",
  ),
  advancedSummaryWithoutFreeCertificate: translationKey(
    "Served with your own proxy's HTTPS, unless you upload a certificate.",
  ),
  dnsSetupTitle: translationKey("DNS Setup"),
  dnsSetupRecordType: translationKey("Type"),
  dnsSetupRecordName: translationKey("Name"),
  dnsSetupRecordValue: translationKey("Value"),
  dnsSetupCopyRecordType: translationKey("Copy record type"),
  dnsSetupCopyRecordName: translationKey("Copy record name"),
  dnsSetupCopyRecordValue: translationKey("Copy record value"),
  dnsSetupRootDomain: translationKey(
    "This is a root domain. If your DNS provider does not allow a CNAME record on it, add an ALIAS, ANAME or flattened CNAME record with the same value instead.",
  ),
  /*
   * How often the sweeps look for a missing record: less often the longer
   * it is missing (Common/Server/Utils/CustomDomain/CnameCheckSchedule,
   * #12165). GuidesDocsFacts holds these sentences to its constants.
   */
  dnsSetupWhatHappensNext: translationKey(
    "We check for this record every 15 minutes for the first hour, hourly for the first day, daily for the first 30 days and weekly after that. Once it is live, we issue a free SSL certificate for this domain. Added it already? Click Check now.",
  ),
  dnsSetupWhatHappensNextUploaded: translationKey(
    "We check for this record every 15 minutes for the first hour, hourly for the first day, daily for the first 30 days and weekly after that. Once it is live, we serve this domain with the certificate you uploaded. Added it already? Click Check now.",
  ),
  dnsSetupWhatHappensNextWithoutFreeCertificate: translationKey(
    "We check for this record every 15 minutes for the first hour, hourly for the first day, daily for the first 30 days and weekly after that. Added it already? Click Check now.",
  ),
  dnsSetupVerifiedWithoutFreeCertificate: translationKey(
    "This installation issues no free certificates: serve HTTPS for this domain at your own proxy, or upload a certificate.",
  ),
  dnsSetupVerifiedNotIssued: translationKey(
    "Your CNAME record is verified, but the free SSL certificate for this domain is not issued yet. Click Check now to try again and see why.",
  ),
  dnsSetupVerifiedExpired: translationKey(
    "Your CNAME record is verified, but the free SSL certificate for this domain has expired. Click Check now to try again and see why.",
  ),
  dnsSetupCheckNow: translationKey("Check now"),
  dnsSetupClose: translationKey("Close"),
  dnsSetupDone: translationKey("Done"),
  dnsSetupVerified: translationKey("Your CNAME record is verified."),
  reissueRateLimit: translationKey(
    "Certificates renew automatically well before they expire, so you do not need to do this to stay online. Because Let's Encrypt rate limits how often the same domain can be issued, a reissue can only be requested once every {{hours}} hours.",
  ),
  addTitle: translationKey("Add Custom Domain"),
  addAddressTitle: translationKey("Domain"),
  addAddressDescription: translationKey(
    "The address people will open. Next, we show the DNS records to add: a CNAME record for it, and a TXT record if its domain is not verified yet.",
  ),
  addSubmit: translationKey("Continue"),
  addNeedsDomainPermission: translationKey(
    "{{domain}} is not one of this project's domains yet, and only somebody who may add project domains can add it. Ask a Project Owner or Project Admin to add {{domain}} in Project Settings → Advanced → Domains, then add this address again.",
  ),
  dnsSetupTxtPurpose: translationKey(
    "Shows this project owns {{domain}}. You add it once, for every address on {{domain}}.",
  ),
  dnsSetupCnamePurpose: translationKey("Points {{domain}} to OneUptime."),
  dnsSetupCheckedAt: translationKey("Checked at {{time}}."),
  dnsSetupWhatHappensNextTwoRecords: translationKey(
    "Add both records, then click Check now. As soon as the TXT record is found, we add this domain and check its CNAME record. After that we keep checking it every 15 minutes for the first hour, hourly for the first day, daily for the first 30 days and weekly after that.",
  ),
  verifyDomainIntro: translationKey(
    "Add this record at your DNS provider, then click Verify Domain.",
  ),
  guideLink: translationKey("Step-by-step guide"),
};

/*
 * What one kind of custom domain says in words of its own: what its domains
 * point to, what its subdomain usually is, and where its CNAME record is
 * set on a self-hosted installation.
 */
export interface CustomDomainKindCopy {
  // The card's description, with {{cnameRecord}}.
  cardDescription: string;
  /*
   * The same, on an installation that issues no free certificates: it does
   * not promise one.
   */
  cardDescriptionWithoutFreeCertificates: string;
  // DNS Setup's first sentence, with {{domain}}.
  dnsSetupIntro: string;
  /*
   * The same, when the project domain is not verified yet and DNS Setup
   * shows its TXT record too.
   */
  dnsSetupIntroTwoRecords: string;
  // Add Custom Domain's example address.
  addressPlaceholder: string;
  // DNS Setup where the installation has no CNAME record, with {{variable}}.
  dnsSetupNotEnabled: string;
  reissueTitle: string;
  reissueDescription: string;
}

export const STATUS_PAGE_CUSTOM_DOMAIN_COPY: CustomDomainKindCopy = {
  cardDescription: translationKey(
    "Serve this status page on your own domain. Point each domain's CNAME record to {{cnameRecord}}, and we issue its SSL certificate and renew it for you.",
  ),
  cardDescriptionWithoutFreeCertificates: translationKey(
    "Serve this status page on your own domain. Point each domain's CNAME record to {{cnameRecord}}.",
  ),
  dnsSetupIntro: translationKey(
    "Add this record at your DNS provider to point {{domain}} to your status page.",
  ),
  dnsSetupIntroTwoRecords: translationKey(
    "Add these two records at your DNS provider to point {{domain}} to your status page.",
  ),
  // An example address, not translated: it is a hostname.
  addressPlaceholder: "status.example.com",
  dnsSetupNotEnabled: translationKey(
    "Custom Domains not enabled for this OneUptime installation. Please contact your server admin to enable this feature. To enable this feature, if you are using Docker compose, the {{variable}} environment variable must be set when starting the OneUptime cluster. If you are using Helm and Kubernetes then set statusPage.cnameRecord in the values.yaml file.",
  ),
  reissueTitle: translationKey("Reissue SSL Certificate for this Status Page"),
  reissueDescription: translationKey(
    "We will ask Let's Encrypt for a brand new certificate for this domain, and replace the one we currently serve with it. Your status page stays online on the existing certificate while this happens, and the new certificate is served within 15 minutes.",
  ),
};

export const DASHBOARD_CUSTOM_DOMAIN_COPY: CustomDomainKindCopy = {
  cardDescription: translationKey(
    "Serve this dashboard on your own domain. Point each domain's CNAME record to {{cnameRecord}}, and we issue its SSL certificate and renew it for you.",
  ),
  cardDescriptionWithoutFreeCertificates: translationKey(
    "Serve this dashboard on your own domain. Point each domain's CNAME record to {{cnameRecord}}.",
  ),
  dnsSetupIntro: translationKey(
    "Add this record at your DNS provider to point {{domain}} to your dashboard.",
  ),
  dnsSetupIntroTwoRecords: translationKey(
    "Add these two records at your DNS provider to point {{domain}} to your dashboard.",
  ),
  // An example address, not translated: it is a hostname.
  addressPlaceholder: "dashboard.example.com",
  dnsSetupNotEnabled: translationKey(
    "Custom Domains not enabled for this OneUptime installation. Please contact your server admin to enable this feature. To enable this feature, if you are using Docker compose, the {{variable}} environment variable must be set when starting the OneUptime cluster. If you are using Helm and Kubernetes then set dashboard.cnameRecord in the values.yaml file.",
  ),
  reissueTitle: translationKey("Reissue SSL Certificate for this Dashboard"),
  reissueDescription: translationKey(
    "We will ask Let's Encrypt for a brand new certificate for this domain, and replace the one we currently serve with it. Your dashboard stays online on the existing certificate while this happens, and the new certificate is served within 15 minutes.",
  ),
};

/*
 * A form's own domain shows the form at its root: report.acme.com, and
 * nothing else on that domain. Forms use the status page CNAME record unless
 * the installation names one of their own (FORM_CNAME_RECORD): one ingress
 * serves every custom domain, so the record that turns custom domains on for
 * status pages turns them on for forms.
 */
export const FORM_CUSTOM_DOMAIN_COPY: CustomDomainKindCopy = {
  cardDescription: translationKey(
    "Serve this form on your own domain, at its root. Point each domain's CNAME record to {{cnameRecord}}, and we issue its SSL certificate and renew it for you.",
  ),
  cardDescriptionWithoutFreeCertificates: translationKey(
    "Serve this form on your own domain, at its root. Point each domain's CNAME record to {{cnameRecord}}.",
  ),
  dnsSetupIntro: translationKey(
    "Add this record at your DNS provider to point {{domain}} to your form.",
  ),
  dnsSetupIntroTwoRecords: translationKey(
    "Add these two records at your DNS provider to point {{domain}} to your form.",
  ),
  // An example address, not translated: it is a hostname.
  addressPlaceholder: "report.example.com",
  dnsSetupNotEnabled: translationKey(
    "Custom Domains not enabled for this OneUptime installation. Please contact your server admin to enable this feature. To enable this feature, if you are using Docker compose, the {{variable}} environment variable must be set when starting the OneUptime cluster. If you are using Helm and Kubernetes then set statusPage.cnameRecord in the values.yaml file: forms use the status page CNAME record.",
  ),
  reissueTitle: translationKey("Reissue SSL Certificate for this Form"),
  reissueDescription: translationKey(
    "We will ask Let's Encrypt for a brand new certificate for this domain, and replace the one we currently serve with it. Your form stays online on the existing certificate while this happens, and the new certificate is served within 15 minutes.",
  ),
};

// The DNS record type a custom domain needs. Not translated: it is DNS.
export const CUSTOM_DOMAIN_RECORD_TYPE: string = "CNAME";

// data-testids of the DNS Setup dialog.
export const DNS_SETUP_TEST_IDS: {
  record: string;
  recordType: string;
  recordName: string;
  recordValue: string;
  rootDomainNote: string;
  whatHappensNext: string;
  // Why Check now is locked, for somebody who may not edit the domain.
  checkNowLocked: string;
  verified: string;
  certificateError: string;
  // The TXT record of a project domain that is not verified yet.
  txtRecord: string;
  txtRecordType: string;
  txtRecordName: string;
  txtRecordValue: string;
  // Each record's status, and what its last check looked up.
  txtStatus: string;
  txtLookedUp: string;
  cnameStatus: string;
  cnameLookedUp: string;
} = {
  record: "dns-setup-record",
  recordType: "dns-setup-record-type",
  recordName: "dns-setup-record-name",
  recordValue: "dns-setup-record-value",
  rootDomainNote: "dns-setup-root-domain",
  whatHappensNext: "dns-setup-what-happens-next",
  checkNowLocked: "dns-setup-check-now-locked",
  verified: "dns-setup-verified",
  certificateError: "dns-setup-certificate-error",
  txtRecord: "dns-setup-txt-record",
  txtRecordType: "dns-setup-txt-record-type",
  txtRecordName: "dns-setup-txt-record-name",
  txtRecordValue: "dns-setup-txt-record-value",
  txtStatus: "dns-setup-txt-status",
  txtLookedUp: "dns-setup-txt-looked-up",
  cnameStatus: "dns-setup-cname-status",
  cnameLookedUp: "dns-setup-cname-looked-up",
};

// data-testids of Add Custom Domain and the server readiness notice.
export const ADD_CUSTOM_DOMAIN_TEST_IDS: {
  readiness: string;
  readinessCheck: string;
} = {
  readiness: "custom-domain-server-readiness",
  readinessCheck: "custom-domain-server-readiness-check",
};

// data-testid of the card's link to its kind's step-by-step guide.
export const CUSTOM_DOMAINS_GUIDE_LINK_TEST_ID: string =
  "custom-domains-guide-link";

/*
 * When an uploaded certificate that expires soon, or has, expires: the
 * line under the Status column's state (#12972). {{date}} is the reader's
 * own way of writing it.
 */
export const UPLOADED_CERTIFICATE_EXPIRY_NOTE: {
  expiring: string;
  expired: string;
} = {
  expiring: translationKey("It expires on {{date}}."),
  expired: translationKey("It expired on {{date}}."),
};

// When a domain's uploaded certificate expires, for the states about it.
export const getUploadedCertificateExpiry: (
  state: CustomDomainState,
  domain: CustomDomainStateInput,
) => Date | undefined = (
  state: CustomDomainState,
  domain: CustomDomainStateInput,
): Date | undefined => {
  if (
    state !== CustomDomainState.UploadedCertificateExpiring &&
    state !== CustomDomainState.UploadedCertificateExpired
  ) {
    return undefined;
  }

  const expiresAt: Date | undefined = domain.customCertificateExpiresAt
    ? new Date(domain.customCertificateExpiresAt)
    : undefined;

  return expiresAt && !Number.isNaN(expiresAt.getTime())
    ? expiresAt
    : undefined;
};

// data-testids of the Status column.
export const STATUS_TEST_IDS: {
  status: string;
  certificateError: string;
  uploadedCertificateExpiry: string;
} = {
  status: "custom-domain-status",
  certificateError: "custom-domain-status-certificate-error",
  uploadedCertificateExpiry: "custom-domain-status-uploaded-certificate-expiry",
};
