//! The security records OneUptime recognizes in a project's own logs (`SecurityLogFormat.ts`).

/// The kinds of security record "Your logs" reads, by Node's values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityLogFormat {
    /// `ssh-sign-in`.
    SshSignIn,
    /// `sudo`.
    Sudo,
    /// `windows-events`.
    WindowsEvents,
    /// `kubernetes-audit`.
    KubernetesAudit,
    /// `aws-cloudtrail`.
    AwsCloudTrail,
    /// `google-cloud-audit`.
    GoogleCloudAudit,
    /// `azure-activity`.
    AzureActivity,
    /// `azure-resource-logs`.
    AzureResourceLogs,
    /// `openstack-audit`.
    OpenStackAudit,
    /// `cef`.
    Cef,
    /// `leef`.
    Leef,
    /// `palo-alto`.
    PaloAlto,
    /// `fortigate`.
    FortiGate,
    /// `cisco-asa`.
    CiscoAsa,
    /// `web-attack`.
    WebAttack,
}

/// Every format, in Node's enum order.
pub const SECURITY_LOG_FORMATS: [SecurityLogFormat; 15] = [
    SecurityLogFormat::SshSignIn,
    SecurityLogFormat::Sudo,
    SecurityLogFormat::WindowsEvents,
    SecurityLogFormat::KubernetesAudit,
    SecurityLogFormat::AwsCloudTrail,
    SecurityLogFormat::GoogleCloudAudit,
    SecurityLogFormat::AzureActivity,
    SecurityLogFormat::AzureResourceLogs,
    SecurityLogFormat::OpenStackAudit,
    SecurityLogFormat::Cef,
    SecurityLogFormat::Leef,
    SecurityLogFormat::PaloAlto,
    SecurityLogFormat::FortiGate,
    SecurityLogFormat::CiscoAsa,
    SecurityLogFormat::WebAttack,
];

impl SecurityLogFormat {
    /// Node's value, as the format attribute and the scan's result keep it.
    pub fn as_str(self) -> &'static str {
        match self {
            SecurityLogFormat::SshSignIn => "ssh-sign-in",
            SecurityLogFormat::Sudo => "sudo",
            SecurityLogFormat::WindowsEvents => "windows-events",
            SecurityLogFormat::KubernetesAudit => "kubernetes-audit",
            SecurityLogFormat::AwsCloudTrail => "aws-cloudtrail",
            SecurityLogFormat::GoogleCloudAudit => "google-cloud-audit",
            SecurityLogFormat::AzureActivity => "azure-activity",
            SecurityLogFormat::AzureResourceLogs => "azure-resource-logs",
            SecurityLogFormat::OpenStackAudit => "openstack-audit",
            SecurityLogFormat::Cef => "cef",
            SecurityLogFormat::Leef => "leef",
            SecurityLogFormat::PaloAlto => "palo-alto",
            SecurityLogFormat::FortiGate => "fortigate",
            SecurityLogFormat::CiscoAsa => "cisco-asa",
            SecurityLogFormat::WebAttack => "web-attack",
        }
    }

    /// The format a value names, when it names one.
    pub fn parse(value: &str) -> Option<SecurityLogFormat> {
        SECURITY_LOG_FORMATS
            .iter()
            .copied()
            .find(|format| format.as_str() == value)
    }

    /// The vendor stamped on every event of the format, unless its line names its own maker.
    pub fn vendor_name(self) -> &'static str {
        match self {
            SecurityLogFormat::SshSignIn => "OpenSSH",
            SecurityLogFormat::Sudo => "Linux",
            SecurityLogFormat::WindowsEvents => "Microsoft",
            SecurityLogFormat::KubernetesAudit => "Kubernetes",
            SecurityLogFormat::AwsCloudTrail => "AWS",
            SecurityLogFormat::GoogleCloudAudit => "Google",
            SecurityLogFormat::AzureActivity => "Microsoft",
            SecurityLogFormat::AzureResourceLogs => "Microsoft",
            SecurityLogFormat::OpenStackAudit => "OpenStack",
            SecurityLogFormat::Cef => "",
            SecurityLogFormat::Leef => "",
            SecurityLogFormat::PaloAlto => "Palo Alto Networks",
            SecurityLogFormat::FortiGate => "Fortinet",
            SecurityLogFormat::CiscoAsa => "Cisco",
            SecurityLogFormat::WebAttack => "",
        }
    }

    /// The product stamped on every event of the format, unless its line names its own.
    pub fn product_name(self) -> &'static str {
        match self {
            SecurityLogFormat::SshSignIn => "SSH",
            SecurityLogFormat::Sudo => "sudo",
            SecurityLogFormat::WindowsEvents => "Windows",
            SecurityLogFormat::KubernetesAudit => "Kubernetes audit log",
            SecurityLogFormat::AwsCloudTrail => "AWS CloudTrail",
            SecurityLogFormat::GoogleCloudAudit => "Google Cloud Audit Logs",
            SecurityLogFormat::AzureActivity => "Azure Activity Log",
            SecurityLogFormat::AzureResourceLogs => "Azure resource logs",
            SecurityLogFormat::OpenStackAudit => "OpenStack audit trail",
            SecurityLogFormat::Cef => "CEF",
            SecurityLogFormat::Leef => "LEEF",
            SecurityLogFormat::PaloAlto => "PAN-OS",
            SecurityLogFormat::FortiGate => "FortiGate",
            SecurityLogFormat::CiscoAsa => "Cisco ASA",
            SecurityLogFormat::WebAttack => "Web server",
        }
    }

    /// One line of the kind, as a reader would recognize it (Node's `example`).
    pub fn example(self) -> &'static str {
        match self {
            SecurityLogFormat::SshSignIn => {
                "sshd[2210]: Failed password for invalid user admin from 203.0.113.7 port 52314 ssh2"
            }
            SecurityLogFormat::Sudo => {
                "sudo: alice : TTY=pts/0 ; PWD=/home/alice ; USER=root ; COMMAND=/usr/bin/cat /etc/shadow"
            }
            SecurityLogFormat::WindowsEvents => {
                r#"{"EventID":4625,"Channel":"Security","ProviderName":"Microsoft-Windows-Security-Auditing","Computer":"WIN-01","TargetUserName":"alice","LogonType":"3","IpAddress":"203.0.113.7","Status":"0xc000006d","SubStatus":"0xc000006a"}"#
            }
            SecurityLogFormat::AwsCloudTrail => {
                r#"{"eventSource":"iam.amazonaws.com","eventName":"CreateAccessKey","userIdentity":{"type":"IAMUser"},"readOnly":false}"#
            }
            SecurityLogFormat::GoogleCloudAudit => {
                r#"{"logName":"projects/acme-prod/logs/cloudaudit.googleapis.com%2Factivity","protoPayload":{"@type":"type.googleapis.com/google.cloud.audit.AuditLog","serviceName":"iam.googleapis.com","methodName":"google.iam.admin.v1.CreateServiceAccountKey","authenticationInfo":{"principalEmail":"alice@example.com"},"requestMetadata":{"callerIp":"203.0.113.7"}}}"#
            }
            SecurityLogFormat::AzureActivity => {
                r#"{"category":"Administrative","operationName":"MICROSOFT.AUTHORIZATION/ROLEASSIGNMENTS/WRITE","resultType":"Success","callerIpAddress":"203.0.113.7","identity":{"claims":{"http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn":"alice@example.com"}},"resourceId":"/SUBSCRIPTIONS/00000000-0000-0000-0000-000000000000"}"#
            }
            SecurityLogFormat::AzureResourceLogs => {
                r#"{"category":"AuditEvent","operationName":"SecretGet","resultSignature":"OK","callerIpAddress":"203.0.113.7","identity":{"claim":{"http://schemas.xmlsoap.org/ws/2005/05/identity/claims/upn":"alice@example.com"}},"properties":{"id":"https://kv-payments.vault.azure.net/secrets/db-password","httpStatusCode":200},"resourceId":"/SUBSCRIPTIONS/00000000-0000-0000-0000-000000000000/RESOURCEGROUPS/PAYMENTS/PROVIDERS/MICROSOFT.KEYVAULT/VAULTS/KV-PAYMENTS"}"#
            }
            SecurityLogFormat::OpenStackAudit => {
                r#"{"event_type":"identity.role_assignment.created","payload":{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"created.role_assignment","outcome":"success","role":"0e6b990380154a2599ce6b6e91548a68","project":"24bdcff1aab8474895dbaac509793de1","user":"2d5ca7ff0a1a4bc6b4a4dd9e8a95ec85"}}"#
            }
            SecurityLogFormat::Cef => {
                "CEF:0|Imperva Inc.|SecureSphere|15.0|Protocol|SQL injection|High|act=block src=203.0.113.7 dst=10.0.0.5 dpt=443 request=/item?id\\=1' or 1\\=1"
            }
            SecurityLogFormat::Leef => {
                "LEEF:1.0|Zscaler|NSSWeblog|5.7|Blocked|cat=Malicious Content\tsrc=192.0.2.15\tdst=203.0.113.80\tusrName=alice@example.com\taction=Blocked\tsev=9"
            }
            SecurityLogFormat::PaloAlto => {
                "1,2026/10/30 10:00:00,012801000000,THREAT,vulnerability,2561,2026/10/30 10:00:00,203.0.113.7,192.0.2.20,0.0.0.0,0.0.0.0,allow-web,,,web-browsing,vsys1,untrust,trust,ethernet1/1,ethernet1/2,default,,48911,1,52314,80,0,0,0x2000,tcp,reset-both,/index.php,Apache Log4j Remote Code Execution Vulnerability(91991),any,critical,client-to-server,7000001234,0x0,Reserved,Reserved"
            }
            SecurityLogFormat::FortiGate => {
                r#"date=2026-10-30 time=10:00:00 devname="FGT60F" devid="FGT60FTK2209A0B1" logid="0419016384" type="utm" subtype="ips" eventtype="signature" level="alert" severity="critical" srcip=203.0.113.7 dstip=192.0.2.20 srcport=52314 dstport=80 action="dropped" attack="Apache.Log4j.Error.Log.Remote.Code.Execution" attackid=51006"#
            }
            SecurityLogFormat::CiscoAsa => {
                r#"%ASA-4-106023: Deny tcp src outside:203.0.113.7/52314 dst inside:192.0.2.5/443 by access-group "outside_access_in" [0x0, 0x0]"#
            }
            SecurityLogFormat::KubernetesAudit => {
                r#"{"apiVersion":"audit.k8s.io/v1","kind":"Event","verb":"create","objectRef":{"resource":"pods","subresource":"exec"}}"#
            }
            SecurityLogFormat::WebAttack => {
                r#"203.0.113.7 - - [19/Oct/2026:10:00:00 +0000] "GET /item?id=1%27%20or%201%3D1 HTTP/1.1" 200 512"#
            }
        }
    }
}

impl std::fmt::Display for SecurityLogFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Every event made from a log line says it came from the logs...
pub const SECURITY_LOG_SOURCE_ATTRIBUTE: &str = "oneuptime.source";
/// ...with this value...
pub const SECURITY_LOG_SOURCE_VALUE: &str = "logs";
/// ...which format it was read as...
pub const SECURITY_LOG_FORMAT_ATTRIBUTE: &str = "oneuptime.log.format";
/// ...and the id of the log record.
pub const SECURITY_LOG_ID_ATTRIBUTE: &str = "oneuptime.log.id";
