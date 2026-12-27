# Active Directory

Know when a domain controller stops, or one of its services does, when domain controllers no longer copy the directory to each other, and when somebody tries to take over the domain. Your domain controllers run the same collector as your other Windows hosts. OneUptime's default config reads what only a domain controller has, so there is no config to write.

:::cards
- [What OneUptime tells you](#what-oneuptime-tells-you): Each failure of a domain, and the alert, monitor or rule for it.
- [Set it up](#set-it-up): Six steps, the collector first.
- [Check from the network](#check-from-the-network): The directory's port, certificate, DNS records and clock.
- [Try it](#try-it): Three small tests that show it works on your domain.
:::

## What OneUptime tells you

| What goes wrong | What tells you |
| --- | --- |
| A domain controller goes down, or its disk fills up | The alerts **Host Stopped Reporting** and **High Filesystem Usage** |
| One of its services stops, such as Active Directory Domain Services, Kerberos, DNS or Netlogon | The alert **Windows Service Stopped** |
| Domain controllers no longer copy the directory or its group policies to each other | [An alert on the errors they log](#alert-on-failed-replication) |
| The directory takes no connections, its certificate runs out, its DNS records are gone or its clock drifts | [Monitors that check from the network](#check-from-the-network) |
| Somebody guesses passwords, copies the password hashes, or changes an administrators group, a group policy or a trust | [Security rules](#turn-on-the-security-rules) |

> [!NOTE]
> OneUptime reads the events and counters of a domain controller as Microsoft documents them. [Try it](#try-it) on your own domain before you rely on it.

## Before you begin

- Domain controllers with Windows Server 2019 or later, administrator rights on each, and outbound HTTPS from them to your OneUptime URL.
- The right to edit the group policy of your domain controllers, if one sets [what Windows records](#set-what-windows-records).
- A [custom probe](/docs/probe/custom-probe) in the same network, for the [checks from the network](#check-from-the-network).

## Set it up

:::steps
### Add your domain controllers

Open **Products → Infrastructure → Hosts**, select **Add Host** and pick **Windows**. Run the command it shows on each domain controller, in PowerShell run as administrator. [Add a host](/docs/telemetry/hosts#add-a-host) explains its options.

Each domain controller appears under **Hosts**. Beside what every Windows host sends, it sends the errors and warnings of its Directory Service, DFS Replication and DNS Server event logs, and five numbers of the directory: LDAP sessions, binds and searches per second, how long the last successful bind took, and the replication operations waiting.

### Open the dashboard

Open **Products → Dashboards**, click **Create Dashboard** and pick **Active Directory Dashboard**. It shows your domain controllers side by side: these numbers, whether the directory's services run, the errors they log, and who changed accounts, groups and policies.

### Turn on the alerts

Open one of the domain controllers under **Hosts**, then its **Recommendations**. Pick **Fleet-wide (All Hosts)**, select **Host Stopped Reporting**, **High Filesystem Usage** and **Windows Service Stopped**, and create them. Each is one monitor for all your hosts, the ones you add later included.

**Windows Service Stopped** watches the services that start with Windows. To see which of the directory's services do, run this on a domain controller:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Alert on failed replication

A domain controller that cannot copy from the others says so in its event logs, with one of these events:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Alert on them with a [Logs monitor](/docs/monitor/logs-monitor):

1. Go to **Monitors** and click **Create Monitor**. Click **More monitor types**, pick **Logs** and enter a name.
2. Pick **A message appears**, and leave **Message contains** empty.
3. Open **More fields**. In **Filter by Attributes**, add the attribute `winlog.event_id`, pick **matches** and paste the line above. Add `winlog.channel` the same way, with `Directory Service OR DFS Replication`: the DNS server has a `4012` of its own. In **Group by Attributes**, add `resource.host.name`.
4. In **When to alert**, keep **More than** `0` and set the **Time window** to **Last 24 hours**.
5. In **What happens**, keep **Create an alert** and title it `Active Directory replication fails on {{resource.host.name}}`.

Each domain controller has an alert of its own, which resolves once it has logged none of these events for a day. The event's text says what failed, and Microsoft explains [how to find the cause](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` and `4012` are of DFS Replication, which copies the group policies.

### Turn on the security rules

On **Products → Security Events → Overview**, click **Turn on recommended**. OneUptime then finds security events in your hosts' logs, and tells you when somebody guesses passwords. For the rest, open **Detections → Rule Library**, search for `Windows` and click **Add** at the rules you want. These are about the domain:

| Rule | What it tells you |
| --- | --- |
| **Password hashes of a Windows domain requested** | Somebody asked for a copy of every password hash, as domain controllers do among themselves (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Somebody collects tickets from which the passwords of service accounts can be cracked (Kerberoasting) |
| **Group policy of a Windows domain changed** | Somebody created, changed, deleted or linked a group policy |
| **Windows account policy changed** | Somebody changed the rules for passwords or for locking accounts |
| **Trust of a Windows domain changed** | Somebody added, changed or removed a trust with another domain |
| **Windows auditing turned off** | Somebody turned off some of what Windows records |
| **Member added to a Windows administrators group** | Somebody became an administrator |
| **Windows account locked out** | An account was locked after too many wrong passwords |
| **Windows event log cleared** | Somebody cleared the Security or System log |

### Set what Windows records

The rules read what Windows writes into the Security log of each domain controller. Windows Server leaves two of the settings they need off: changes to the directory, and failed Kerberos sign-ins. Turn on the four that matter on a domain controller alone, in PowerShell run as administrator:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

If a group policy sets the advanced audit policy of your domain controllers, or you want one to, set it there instead, under **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows then records [only what group policies name](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), so name everything the rules read:

| Category | Settings, and what each has to record |
| --- | --- |
| Account Logon | Kerberos Authentication Service: failure. Kerberos Service Ticket Operations: success |
| Account Management | Security Group Management: success. User Account Management: success and failure |
| DS Access | Directory Service Access: success. Directory Service Changes: success |
| Logon/Logoff | Logoff: success. Logon: success and failure |
| Policy Change | Authentication Policy Change: success |

The Security log then fills faster, and overwrites its oldest events once it is full: give it more than the 20 MB it starts with if you look back in it. Most of it stays on the domain controller. OneUptime takes no successful network or service sign-ins, of the Kerberos tickets only those that can be cracked, and no copies of the directory that domain controllers or Microsoft Entra Connect (`MSOL_…`) make.
:::

## Check from the network

A domain controller can look healthy from the inside while nobody reaches it. Add these monitors, checked by your custom probe:

| What to check | Monitor | What to enter |
| --- | --- | --- |
| The directory answers | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` and port `389`, with **Require an LDAP answer** turned on. Port `3268` is the global catalog, `88` is Kerberos |
| Its certificate for LDAP over TLS is valid and not about to expire | [SSL Certificate](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. For a certificate of your own authority, [change the criteria](/docs/monitor/ssl-certificate-monitor#troubleshooting) |
| Computers find the domain controllers | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, the record type `SRV`, and a domain controller as the DNS server |
| Its clock is right | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. The default criteria alert at one second; Kerberos refuses sign-ins at five minutes |

## Try it

| Do this | What follows |
| --- | --- |
| Stop Active Directory Web Services, which only administration tools use, on one domain controller for ten minutes: `Stop-Service ADWS`, then `Start-Service ADWS` | **Windows Service Stopped** opens an alert after about five minutes, and resolves it once the service runs |
| Create an empty group policy, then delete it | **Group policy of a Windows domain changed** opens a case |
| Sign in ten times within five minutes with a wrong password, on one computer and as a test account | **Brute force from one IP address** opens a case |

## Troubleshooting

:::details The dashboard's numbers of the directory stay empty
The domain controller may run a Collector Config of your own, which reads only what it names: [Change what hosts collect](/docs/telemetry/hosts#change-what-hosts-collect) says which receivers to copy from OneUptime's default. If it runs the default, look into [its collector's log](/docs/telemetry/hosts#check-on-a-hosts-collector), which says at each start which logs and counters it did not find.
:::

:::details The empty group policy opened no case
Look for the events of its creation (`5137`) and deletion (`5141`), on the domain controller where you made the change:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

If there are none, the container of the group policies has no auditing entry. In **Active Directory Users and Computers**, turn on **View → Advanced Features** and add one to **System → Policies**, for **Everyone**, **Success**, on **This object and all descendant objects**. Microsoft shows [each click for the whole domain](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details A service of ours copies the directory, and each copy opens a case
A backup or a password synchronization may read the hashes for a good reason. Open the rule **Password hashes of a Windows domain requested** under **Detections → Detection Rules**, and leave out its account in **Sigma Rule (YAML)**:

```yaml
detection:
  selection:
    EventID: 4662
    Properties|contains: 1131f6ad-9c07-11d1-f79f-00c04fc2dcd2
  filter_backup:
    SubjectUserName: svc-backup
  condition: selection and not filter_backup
```
:::

## Next steps

:::cards
- [Security Events](/docs/telemetry/security-events): Search what your domain controllers recorded, and write rules of your own.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Import the sign-ins and changes of the cloud side of your directory.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Import its alerts, those of Defender for Identity on your domain controllers included.
- [Hosts](/docs/telemetry/hosts): Change what your hosts collect, and check on their collectors.
:::
