//! The security log parsers, held to Node's own suites (`packages/Common/Tests/Utils/
//! SecurityEvent/LogParsers`) and to the events Node's parsers make of the same lines.

#[path = "../log_parsers/azure_and_cloud_audit.rs"]
mod azure_and_cloud_audit;
#[path = "../log_parsers/cisco_asa.rs"]
mod cisco_asa;
#[path = "../log_parsers/cloudtrail.rs"]
mod cloudtrail;
#[path = "../log_parsers/common.rs"]
mod common;
#[path = "../log_parsers/database_server.rs"]
mod database_server;
#[path = "../log_parsers/dispatcher.rs"]
mod dispatcher;
#[path = "../log_parsers/firewall_fixtures.rs"]
mod firewall_fixtures;
#[path = "../log_parsers/fortigate.rs"]
mod fortigate;
#[path = "../log_parsers/kubernetes_audit.rs"]
mod kubernetes_audit;
#[path = "../log_parsers/log_line.rs"]
mod log_line;
#[path = "../log_parsers/openstack_audit.rs"]
mod openstack_audit;
#[path = "../log_parsers/oracle.rs"]
mod oracle;
#[path = "../log_parsers/palo_alto.rs"]
mod palo_alto;
#[path = "../log_parsers/request_and_scrubbed.rs"]
mod request_and_scrubbed;
#[path = "../log_parsers/security_device.rs"]
mod security_device;
#[path = "../log_parsers/ssh.rs"]
mod ssh;
#[path = "../log_parsers/sudo.rs"]
mod sudo;
#[path = "../log_parsers/web_attack.rs"]
mod web_attack;
#[path = "../log_parsers/windows.rs"]
mod windows;
#[path = "../log_parsers/windows_security_log.rs"]
mod windows_security_log;
