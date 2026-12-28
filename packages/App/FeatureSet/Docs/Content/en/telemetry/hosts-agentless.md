# Hosts Without an Agent

Monitor Linux, FreeBSD, OpenBSD and Windows servers, SNMP-capable hosts and appliances, and bare-metal BMCs without installing software on the target machine. A OneUptime probe polls each host using read-only commands and converts what it collects into the same OpenTelemetry metrics the [OpenTelemetry Collector](/docs/telemetry/hosts) sends, so every **Hosts** page, health status rule, and [Host Monitor](/docs/monitor/host-monitor) template works the same way.

:::cards
- [Collector or probe?](#collector-or-probe): Compare agentless polling with the OpenTelemetry Collector.
- [Before you begin](#before-you-begin): Set up a custom probe and least-privilege read-only credentials.
- [Add a host without an agent](#add-a-host-without-an-agent): Create a credential profile, test the connection, and trust the fingerprint.
- [Troubleshooting](#troubleshooting): Resolve fingerprint, authentication, permission, and reachability errors.
:::

## How it works

```mermaid
flowchart TB
    OU["OneUptime"] -->|"poll due hosts<br/>every 10 seconds"| P["Your probe"]
    P -->|"SSH, WinRM,<br/>SNMP or Redfish"| H["Linux, Windows,<br/>SNMP or BMC host"]
    P -->|"OTLP metrics<br/>over HTTPS"| OU
    OU --> V["Host pages, health<br/>and Host Monitors"]
```

Every 10 seconds, your probe asks OneUptime for hosts due for collection and pending connection tests. For each due host, the probe connects over the configured protocol using read-only queries, translates the readings into standard OpenTelemetry `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status`, and `hw.*` metrics, and uploads them to OneUptime. All existing Host views, health checks, and alert templates evaluate those metrics identically to a collector-managed host.

## Collector or probe?

| | OpenTelemetry Collector | Probe (this page) |
| --- | --- | --- |
| Software on the host | `otelcol-contrib` and `opampsupervisor` | None |
| CPU, memory, disk, network, processes, services | Included | What [the protocol reads](#what-each-protocol-reads) |
| Bare-metal hardware (PSU, fans, thermal, RAID) | Not included | Included (Redfish BMC) |
| System logs, Windows Event Logs, continuous profiles | Included | Not included (switch to Collector anytime) |
| Network direction | Outbound HTTPS from each host | Inbound from your probe to each host |
| Largest report per collection | No limit | 16 MiB |
| Best fit | Production hosts needing logs and deep telemetry | Locked-down hosts, Windows fleets, legacy appliances, bare-metal BMCs |

You can switch any host between **Agentless (Probe)** and **OpenTelemetry Collector** at any time on the host's **Settings** page while keeping its history, monitors, labels, and owners.

### What each protocol reads

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, memory, swap, uptime | Yes | Yes | Yes | Yes |
| Load average | Yes | Yes | No | With `UCD-SNMP-MIB` |
| Space on file systems | Yes | Yes | Yes | Yes |
| Inodes of file systems | Yes | Yes | No | No |
| Network traffic | Yes | Yes | Yes | Yes |
| Disk reads and writes | Yes | Yes | Yes | No |
| Number of processes | By state | By state | In total | In total |
| Top processes, once switched on | Yes | Yes | Yes | No |
| Services | systemd units | No | Windows services | No |

Redfish reads the hardware of a server and nothing of its operating system. Over SSH and WinRM, what a host did not give is listed with the reason, in the result of its connection test and on its **Settings** page.

## Before you begin

- **A probe that can reach your hosts.** Use a [custom probe](/docs/probe/custom-probe) deployed in your private network. On OneUptime Cloud, shared probes never receive host credentials. On a self-hosted installation, your instance's own probes can collect as well.
- **Read-only credentials for each protocol you plan to use.** Create a dedicated least-privilege account instead of `root` or a domain administrator:

:::tabs
@tab Linux / BSD (SSH)
Create a dedicated read-only user without `sudo`, add the public half of an Ed25519 key pair to its `authorized_keys`, and note the host's SSH fingerprint so you can verify it on first connect:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

On FreeBSD and OpenBSD, create the user as root with the system's own commands:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Over TCP port `22`, the probe runs only commands that read, and never `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` and `head`. It reads files in `/proc`, and `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` and `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` and `cat`.

@tab Windows (WinRM)
Enable WinRM over HTTPS on TCP port `5986` and create a dedicated local or Active Directory account. For CPU, memory, disks, network and processes, it needs no administrator rights:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Grant the account **Enable Account** and **Remote Enable** on the `root\cimv2` WMI namespace via `wmimgmt.msc` (or Group Policy across a domain). On a domain controller, the two groups are groups of the domain: add the account with `Add-ADGroupMember`. Prefer **WinRM NTLM** (NTLMv2 over HTTPS `5986`) over **WinRM Basic**.

Windows services need more. Over the network, Windows lists them only to an administrator of the server, or to an account that was given [the right to list and query them](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). A domain account works best: over the network, Windows holds back the rights of a local administrator unless `LocalAccountTokenFilterPolicy` is set. To go without services, turn off **Collect service states** under **More fields**, or later on the host's **Settings** page.

@tab SNMP
Configure `snmpd` on UDP port `161` with a read-only SNMPv3 `authPriv` user (SHA-256 or SHA-512 authentication and AES-128 or AES-256 privacy). Use SNMPv2c community strings only on isolated legacy networks:

```conf title="snmpd.conf"
rouser oneuptime priv
```

The probe reads standard `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB`, and `IF-MIB` OIDs.

@tab Bare-Metal BMC (Redfish)
Create a **ReadOnly** user in your server's BMC web interface (Dell iDRAC, HPE iLO, Supermicro BMC, or Lenovo XCC) reachable on TCP port `443`.

The probe calls only HTTP `GET` endpoints under `/redfish/v1/` and emits `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status`, and `hw.disk.status` metrics, which work with OneUptime's bare-metal alert templates.
:::

## Add a host without an agent

:::steps
### Create a credential profile

Open **Products → Infrastructure → Hosts → Configuration → Credential Profiles** and create a profile for your protocol and authentication method. Save a profile once and reuse it across as many hosts as you need.

### Open Add Host

Open **Products → Infrastructure → Hosts**, click **Add Host**, and select **Monitor Without an Agent**.

### Pick a protocol, probe and profile

Choose **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP**, or **Bare-Metal BMC (Redfish)**. Enter the host's IP address or hostname, pick your custom probe, and select the credential profile. Open **More fields** to change the port, TLS setting or collection interval (1 to 60 minutes), and what is collected: **Collect service states** is on, and **Collect top processes** is off until you switch it on.

### Test connection and trust the fingerprint

Click **Test Connection**. The probe connects to the host, verifies authentication, and reports the detected OS, CPU cores, memory, and filesystems. It also lists what it could not read and why, such as services on a host without systemd, or on Windows without the right to them.

For SSH hosts and self-signed WinRM HTTPS or Redfish certificates, the first test stops before sending credentials (or fails certificate validation) and displays the host's SHA-256 fingerprint. Verify the fingerprint against the host and click **Trust this fingerprint & re-test**.

### Save and start monitoring

Click **Save & Start Monitoring**. The host opens with its **Agentless Data Collection (Probe)** status card showing **Collecting** once the first poll succeeds.
:::

## Add many hosts at once

### Bulk import (CSV or list)

Open **Add Host → Monitor Without an Agent** and switch to **Bulk import (CSV / list)** to onboard up to 250 hosts in one batch using a shared protocol, probe, and credential profile. Paste one host per line or a CSV with optional columns:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code (Terraform)

Both `HostCredentialProfile` and `Host` are exposed through the OneUptime API and Terraform provider, with all secret attributes marked write-only and sensitive:

```hcl title="agentless-hosts.tf"
resource "oneuptime_host_credential_profile" "linux_ssh" {
  name            = "Linux Prod SSH"
  protocol        = "SSH"
  auth_method     = "SshKey"
  username        = "oneuptime"
  ssh_private_key = var.oneuptime_ssh_private_key
}

resource "oneuptime_host" "web_prod_01" {
  name                           = "web-prod-01"
  host_identifier                = "web-prod-01"
  collection_method              = "Probe"
  collection_protocol            = "SSH"
  collection_address             = "10.0.1.10"
  collection_port                = 22
  collection_probe_id            = var.custom_probe_id
  host_credential_profile_id     = oneuptime_host_credential_profile.linux_ssh.id
  collection_interval_in_minutes = 1

  # Top processes are off by default. maxProcesses is how many to read, 25 if left out.
  collection_options = jsonencode({ collectProcesses = true, maxProcesses = 50 })
}
```

## Security and fingerprint pinning

- **Encrypted, write-only credentials.** Passwords, SSH private keys, SSH passphrases, SNMP community strings, and SNMPv3 keys are encrypted at rest and never returned by the API or Dashboard. They are decrypted in memory only when dispatched over HTTPS to the assigned probe.
- **Strict identity pinning.** SSH host keys and TLS certificates (WinRM HTTPS and Redfish) are never accepted blindly. Pin a SHA-256 fingerprint once; if the host's key or certificate changes later, collection pauses immediately with `HostKeyChanged` or `CertificateChanged` until you review the new fingerprint and click **Trust new fingerprint & retry**.
- **Automatic lockout protection.** On `AuthenticationFailed`, OneUptime pauses scheduled polling immediately instead of retrying bad credentials, preventing Active Directory account lockouts and `fail2ban` bans. Fix the credential profile and click **Try Again**.

## Switch between a probe and the collector

Open any host's **Settings** page:

- On an agentless host, click **Switch to Collector**, then run the command from the host's **Collector** page on the machine. It installs the [OpenTelemetry Collector](/docs/telemetry/hosts) for logs, Windows Event Logs, or continuous profiling, and says which host the machine is (`--host-name`): the host keeps its history, monitors, labels, and owners, whatever the machine calls itself.
- On a collector host, click **Switch to Agentless (Probe)**, pick a protocol, probe, and credential profile, and stop the collector once the first probe poll succeeds.

## Reference

| Setting | Default | Limit or notes |
| --- | --- | --- |
| Collect every | 1 minute | Whole minutes from 1 to 60. A host read less often than every 5 minutes turns **Not reporting** only once two readings in a row are missing, not after 15 minutes, and its [Host Stopped Reporting](/docs/monitor/host-monitor) monitor waits as long. |
| Concurrent collections per probe | 16 | Slower collections never stack |
| Largest report per collection | 16 MiB | Use the OpenTelemetry Collector for larger hosts |
| Connection test timeouts | 90 seconds to start, 120 seconds to run | Up to 10 active tests per project |
| Top processes collected | None until you switch on **Collect top processes**, then 25 | From 1 to 100, with `maxProcesses` in the host's `collectionOptions` over the API or Terraform |
| Bulk CSV import | 1 batch | Up to 250 hosts per import |

## Troubleshooting

:::details Host key or TLS certificate is not trusted or changed
When the host presents an unpinned SSH key (`HostKeyUntrusted`) or self-signed TLS certificate (`CertificateUntrusted`), verify its SHA-256 fingerprint on the target machine and trust it in OneUptime. If the key or certificate rotated (`HostKeyChanged` or `CertificateChanged`), confirm the rotation was intentional, then click **Trust new fingerprint & retry** on the host's **Settings** page.
:::

:::details Authentication failed and collection paused
OneUptime pauses polling automatically on `AuthenticationFailed` to protect against Active Directory lockouts and `fail2ban` bans. Check the username, domain, key, or SNMPv3 keys under **Hosts → Configuration → Credential Profiles**, then click **Try Again** on the host's **Settings** page.
:::

:::details Permission denied reading metrics or services
Verify that the Linux user can read `/proc` and run `systemctl list-units`, that the Windows account belongs to `Remote Management Users` and `Performance Monitor Users` with read-only `root\cimv2` access, or that the Redfish user has the **ReadOnly** role. When only a part is refused, such as Windows services, the rest is collected, and the host's **Settings** page lists what was left out and why.
:::

:::details Host unreachable or connection timed out
Confirm your custom probe can reach the target host on TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP), or TCP `443` (Redfish), and that host firewalls allow traffic from the probe's IP address.
:::

:::details The probe did not pick up the connection test
Check that your selected custom probe is connected and updated to a OneUptime release that supports agentless host collection. A test expires after 90 seconds if no probe claims it.
:::

:::details A host is listed twice after it was switched to the collector
The collector was installed with a command that does not say which host the machine is, such as the one under **Add Host**, and the machine calls itself something else than the host is called in OneUptime: `web-prod-01`, for example, and not `web-prod-01.example.com`. Run the command from the first host's **Collector** page on the machine, then delete the second host. For a collector you set up by hand, set `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` in its environment instead, where `NAME` is the **Host Name (host.name)** on the first host's **Settings** page.
:::

## Next steps

:::cards
- [Hosts](/docs/telemetry/hosts): Install the managed OpenTelemetry Collector in one command.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Configure `otelcol-contrib` manually for logs and custom scrapers.
- [Host Monitor](/docs/monitor/host-monitor): Alert on CPU, memory, disk, services, and bare-metal BMC hardware.
- [Custom Probe](/docs/probe/custom-probe): Deploy a custom probe inside your private network.
:::
