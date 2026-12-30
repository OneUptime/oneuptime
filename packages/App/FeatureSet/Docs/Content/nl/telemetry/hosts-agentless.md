# Hosts zonder agent

Bewaak Linux-, FreeBSD-, OpenBSD- en Windows-servers, SNMP-geschikte hosts en appliances en bare-metal BMC's zonder software op de doelmachine te installeren. Een OneUptime-sonde pollt elke host met alleen-lezen opdrachten en zet wat hij verzamelt om in dezelfde OpenTelemetry-metrics die de [OpenTelemetry Collector](/docs/telemetry/hosts) verstuurt, zodat elke pagina onder **Hosts**, elke gezondheidsregel en elk [Hostmonitor](/docs/monitor/host-monitor)-sjabloon op dezelfde manier werkt.

:::cards
- [Collector of sonde?](#collector-of-sonde): Vergelijk pollen zonder agent met de OpenTelemetry Collector.
- [Voordat je begint](#voordat-je-begint): Stel een aangepaste sonde en alleen-lezen inloggegevens met minimale rechten in.
- [Een host zonder agent toevoegen](#een-host-zonder-agent-toevoegen): Maak een inloggegevensprofiel aan, test de verbinding en vertrouw de vingerafdruk.
- [Problemen oplossen](#problemen-oplossen): Los fouten met vingerafdrukken, authenticatie, machtigingen en bereikbaarheid op.
:::

## Hoe het werkt

```mermaid
flowchart TB
    OU["OneUptime"] -->|"pollt geplande hosts<br/>elke 10 seconden"| P["Je sonde"]
    P -->|"SSH, WinRM,<br/>SNMP of Redfish"| H["Linux-, Windows-,<br/>SNMP- of BMC-host"]
    P -->|"OTLP-metrics<br/>via HTTPS"| OU
    OU --> V["Hostpagina's, status<br/>en Hostmonitoren"]
```

Elke 10 seconden vraagt je sonde OneUptime welke hosts aan de beurt zijn voor verzameling en welke verbindingstests openstaan. Voor elke host die aan de beurt is, maakt de sonde verbinding via het geconfigureerde protocol met alleen-lezen query's, vertaalt de metingen naar standaard OpenTelemetry-metrics `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` en `hw.*`, en uploadt ze naar OneUptime. Alle bestaande Host-weergaven, gezondheidscontroles en waarschuwingssjablonen beoordelen die metrics op precies dezelfde manier als bij een host met een collector.

## Collector of sonde?

| | OpenTelemetry Collector | Sonde (deze pagina) |
| --- | --- | --- |
| Software op de host | `otelcol-contrib` en `opampsupervisor` | Geen |
| CPU, geheugen, schijf, netwerk, processen, services | Inbegrepen | Wat [het protocol leest](#wat-elk-protocol-leest) |
| Bare-metal hardware (PSU, ventilatoren, temperatuur, RAID) | Niet inbegrepen | Inbegrepen (Redfish BMC) |
| Systeemlogs, Windows Event Logs, continue profielen | Inbegrepen | Niet inbegrepen (stap op elk moment over op Collector) |
| Netwerkrichting | Uitgaand HTTPS vanaf elke host | Inkomend vanaf je sonde naar elke host |
| Grootste rapport per verzameling | Geen limiet | 16 MiB |
| Beste keuze | Productiehosts die logs en uitgebreide telemetrie nodig hebben | Afgeschermde hosts, Windows-omgevingen, legacy-appliances, bare-metal BMC's |

Je kunt elke host op elk moment op de pagina **Instellingen** van de host omschakelen tussen **Zonder agent (Sonde)** en **OpenTelemetry Collector**, met behoud van geschiedenis, monitoren, labels en eigenaren.

### Wat elk protocol leest

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, geheugen, swap, looptijd | Ja | Ja | Ja | Ja |
| Gemiddelde belasting | Ja | Ja | Nee | Met `UCD-SNMP-MIB` |
| Ruimte op bestandssystemen | Ja | Ja | Ja | Ja |
| Inodes van bestandssystemen | Ja | Ja | Nee | Nee |
| Netwerkverkeer | Ja | Ja | Ja | Ja |
| Lezen en schrijven op schijven | Ja | Ja | Ja | Nee |
| Aantal processen | Per status | Per status | In totaal | In totaal |
| Topprocessen, zodra ze aan staan | Ja | Ja | Ja | Nee |
| Services | systemd-units | Nee | Windows-services | Nee |

Redfish leest de hardware van een server en niets van het besturingssysteem. Bij SSH en WinRM staat wat een host niet gaf, met de reden, in het resultaat van de verbindingstest en op de pagina **Instellingen** van de host.

## Voordat je begint

- **Een sonde die je hosts kan bereiken.** Gebruik een [aangepaste sonde](/docs/probe/custom-probe) die in je privénetwerk is geïmplementeerd. Op OneUptime Cloud ontvangen gedeelde sondes nooit hostinloggegevens. Bij een zelf gehoste installatie kunnen de eigen sondes van je instantie ook verzamelen.
- **Alleen-lezen inloggegevens voor elk protocol dat je wilt gebruiken.** Maak een apart account met minimale rechten aan in plaats van `root` of een domeinbeheerder:

:::tabs
@tab Linux / BSD (SSH)
Maak een aparte alleen-lezen gebruiker aan zonder `sudo`, voeg de publieke helft van een Ed25519-sleutelpaar toe aan diens `authorized_keys` en noteer de SSH-vingerafdruk van de host zodat je die bij de eerste verbinding kunt verifiëren:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Op FreeBSD en OpenBSD maak je de gebruiker als root aan met de eigen opdrachten van het systeem:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Via TCP-poort `22` voert de sonde alleen leesopdrachten uit, en nooit `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` en `head`. Ze leest bestanden in `/proc` en `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` en `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` en `cat`.

@tab Windows (WinRM)
Schakel WinRM via HTTPS in op TCP-poort `5986` en maak een apart lokaal account of Active Directory-account aan. Voor CPU, geheugen, schijven, netwerk en processen heeft het geen beheerdersrechten nodig:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Geef het account de rechten **Enable Account** en **Remote Enable** op de WMI-naamruimte `root\cimv2` via `wmimgmt.msc` (of via Groepsbeleid in een domein). Op een domeincontroller zijn de twee groepen groepen van het domein: voeg het account toe met `Add-ADGroupMember`. Geef de voorkeur aan **WinRM NTLM** (NTLMv2 via HTTPS `5986`) boven **WinRM Basic**.

Windows-services vragen meer. Via het netwerk toont Windows ze alleen aan een beheerder van de server, of aan een account dat [het recht heeft gekregen om ze op te sommen en op te vragen](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Een domeinaccount is de beste keuze: via het netwerk houdt Windows de rechten van een lokale beheerder achter zolang `LocalAccountTokenFilterPolicy` niet is ingesteld. Zonder services: zet **Servicestatussen verzamelen** uit onder **Meer velden**, of later op de pagina **Instellingen** van de host.

@tab SNMP
Configureer `snmpd` op UDP-poort `161` met een alleen-lezen SNMPv3 `authPriv`-gebruiker (SHA-256- of SHA-512-authenticatie en AES-128- of AES-256-versleuteling). Gebruik SNMPv2c-communitystrings alleen op geïsoleerde legacy-netwerken:

```conf title="snmpd.conf"
rouser oneuptime priv
```

De sonde leest standaard OID's uit `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` en `IF-MIB`.

@tab Bare-metal BMC (Redfish)
Maak een **ReadOnly**-gebruiker aan in de webinterface van de BMC van je server (Dell iDRAC, HPE iLO, Supermicro BMC of Lenovo XCC), bereikbaar op TCP-poort `443`.

De sonde roept alleen HTTP `GET`-eindpunten onder `/redfish/v1/` aan en levert de metrics `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` en `hw.disk.status`, die werken met de bare-metal waarschuwingssjablonen van OneUptime.
:::

## Een host zonder agent toevoegen

:::steps
### Maak een inloggegevensprofiel aan

Open **Producten → Infrastructuur → Hosts → Configuratie → Inloggegevensprofielen** en maak een profiel aan voor je protocol en authenticatiemethode. Sla een profiel één keer op en hergebruik het voor zoveel hosts als je nodig hebt.

### Open Host toevoegen

Open **Producten → Infrastructuur → Hosts**, klik op **Host toevoegen** en kies **Bewaken zonder agent**.

### Kies een protocol, sonde en profiel

Kies **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** of **Bare-metal BMC (Redfish)**. Vul het IP-adres of de hostnaam in, kies je aangepaste sonde en selecteer het inloggegevensprofiel. Open **Meer velden** om de poort, TLS-instelling of het verzamelinterval (1 tot 60 minuten) aan te passen, en wat er wordt verzameld: **Servicestatussen verzamelen** staat aan, en **Topprocessen verzamelen** staat uit tot je het aanzet.

### Test de verbinding en vertrouw de vingerafdruk

Klik op **Verbinding testen**. De sonde maakt verbinding met de host, controleert de authenticatie en meldt het gedetecteerde besturingssysteem, de CPU-kernen, het geheugen en de bestandssystemen. Ze meldt ook wat ze niet kon lezen en waarom, zoals services op een host zonder systemd, of onder Windows zonder het recht erop.

Bij SSH-hosts en zelfondertekende WinRM HTTPS- of Redfish-certificaten stopt de eerste test voordat inloggegevens worden verstuurd (of mislukt de certificaatvalidatie) en wordt de SHA-256-vingerafdruk van de host getoond. Controleer de vingerafdruk op de host en klik op **Deze vingerafdruk vertrouwen en opnieuw testen**.

### Opslaan en bewaking starten

Klik op **Opslaan en bewaking starten**. De host opent met de statuskaart **Gegevensverzameling zonder agent (Sonde)**, die **Verzamelt** toont zodra de eerste poll slaagt.
:::

## Veel hosts tegelijk toevoegen

### Bulkimport (CSV of lijst)

Open **Host toevoegen → Bewaken zonder agent** en schakel over naar **Bulkimport (CSV / lijst)** om tot 250 hosts in één batch toe te voegen met een gedeeld protocol, sonde en inloggegevensprofiel. Plak één host per regel of een CSV met optionele kolommen:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastructure as Code (Terraform)

Zowel `HostCredentialProfile` als `Host` zijn beschikbaar via de OneUptime-API en de Terraform-provider, waarbij alle geheime attributen als alleen-schrijven en gevoelig zijn gemarkeerd:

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

## Beveiliging en vastzetten van vingerafdrukken

- **Versleutelde inloggegevens met alleen-schrijftoegang.** Wachtwoorden, SSH-privésleutels, SSH-wachtwoordzinnen, SNMP-communitystrings en SNMPv3-sleutels worden versleuteld opgeslagen en nooit teruggegeven door de API of het dashboard. Ze worden alleen in het geheugen ontsleuteld wanneer ze via HTTPS naar de toegewezen sonde worden gestuurd.
- **Strikte identiteitsvastlegging.** SSH-hostsleutels en TLS-certificaten (WinRM HTTPS en Redfish) worden nooit blindelings geaccepteerd. Zet een SHA-256-vingerafdruk één keer vast; als de sleutel of het certificaat van de host later verandert, pauzeert de verzameling direct met `HostKeyChanged` of `CertificateChanged` totdat je de nieuwe vingerafdruk controleert en klikt op **Nieuwe vingerafdruk vertrouwen en opnieuw proberen**.
- **Automatische bescherming tegen accountvergrendeling.** Bij `AuthenticationFailed` pauzeert OneUptime het geplande pollen onmiddellijk in plaats van foutieve inloggegevens opnieuw te proberen, zodat Active Directory-accountvergrendelingen en `fail2ban`-blokkades worden voorkomen. Corrigeer het inloggegevensprofiel en klik op **Opnieuw proberen**.

## Schakelen tussen een sonde en de collector

Open de pagina **Instellingen** van een host:

- Klik op een host zonder agent op **Overschakelen naar Collector** en voer daarna op de machine de opdracht uit van de pagina **Collector** van de host. Die installeert de [OpenTelemetry Collector](/docs/telemetry/hosts) voor logs, Windows Event Logs of continue profilering en zegt welke host de machine is (`--host-name`): de host houdt zijn geschiedenis, monitoren, labels en eigenaren, hoe de machine zichzelf ook noemt.
- Klik op een host met collector op **Overschakelen naar Zonder agent (Sonde)**, kies een protocol, sonde en inloggegevensprofiel, en stop de collector zodra de eerste poll van de sonde slaagt.

## Referentie

| Instelling | Standaard | Limiet of opmerkingen |
| --- | --- | --- |
| Verzamelen elke | 1 minuut | Hele minuten van 1 tot 60. Een host die minder vaak dan elke 5 minuten wordt gelezen, krijgt pas de status **Rapporteert niet** als er twee metingen achter elkaar ontbreken, niet na 15 minuten, en zijn monitor [Host Stopped Reporting](/docs/monitor/host-monitor) wacht even lang. |
| Gelijktijdige verzamelingen per sonde | 16 | Tragere verzamelingen stapelen zich nooit op |
| Grootste rapport per verzameling | 16 MiB | Gebruik de OpenTelemetry Collector voor grotere hosts |
| Time-outs voor verbindingstests | 90 seconden om te starten, 120 seconden om uit te voeren | Maximaal 10 actieve tests per project |
| Verzamelde topprocessen | Geen tot je **Topprocessen verzamelen** aanzet, daarna 25 | Van 1 tot 100, met `maxProcesses` in de `collectionOptions` van de host, via de API of Terraform |
| Bulk CSV-import | 1 batch | Maximaal 250 hosts per import |

## Problemen oplossen

:::details Hostsleutel of TLS-certificaat is niet vertrouwd of gewijzigd
Wanneer de host een niet-vastgezette SSH-sleutel (`HostKeyUntrusted`) of een zelfondertekend TLS-certificaat (`CertificateUntrusted`) aanbiedt, controleer je de SHA-256-vingerafdruk op de doelmachine en vertrouw je die in OneUptime. Als de sleutel of het certificaat is geroteerd (`HostKeyChanged` of `CertificateChanged`), bevestig dan dat de rotatie bedoeld was en klik op **Nieuwe vingerafdruk vertrouwen en opnieuw proberen** op de pagina **Instellingen** van de host.
:::

:::details Authenticatie mislukt en verzameling gepauzeerd
OneUptime pauzeert het pollen automatisch bij `AuthenticationFailed` om Active Directory-vergrendelingen en `fail2ban`-blokkades te voorkomen. Controleer de gebruikersnaam, het domein, de sleutel of SNMPv3-sleutels onder **Hosts → Configuratie → Inloggegevensprofielen** en klik daarna op **Opnieuw proberen** op de pagina **Instellingen** van de host.
:::

:::details Toegang geweigerd bij het lezen van metrics of services
Controleer of de Linux-gebruiker `/proc` kan lezen en `systemctl list-units` kan uitvoeren, of het Windows-account lid is van `Remote Management Users` en `Performance Monitor Users` met alleen-lezen toegang tot `root\cimv2`, of dat de Redfish-gebruiker de rol **ReadOnly** heeft. Wordt alleen een deel geweigerd, zoals Windows-services, dan wordt de rest verzameld en staat op de pagina **Instellingen** van de host wat ontbreekt en waarom.
:::

:::details Host onbereikbaar of time-out bij verbinding
Controleer of je aangepaste sonde de doelhost kan bereiken op TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) of TCP `443` (Redfish), en of firewalls op de host verkeer vanaf het IP-adres van de sonde toestaan.
:::

:::details De sonde heeft de verbindingstest niet opgepakt
Controleer of de gekozen aangepaste sonde verbonden is en is bijgewerkt naar een OneUptime-release die hostverzameling zonder agent ondersteunt. Een test verloopt na 90 seconden als geen enkele sonde hem oppakt.
:::

:::details Een host staat twee keer in de lijst nadat hij is overgeschakeld naar de collector
De collector is geïnstalleerd met een opdracht die niet zegt welke host de machine is, zoals die onder **Host toevoegen**, en de machine noemt zichzelf anders dan de host in OneUptime heet: bijvoorbeeld `web-prod-01` en niet `web-prod-01.example.com`. Voer op de machine de opdracht uit van de pagina **Collector** van de eerste host en verwijder daarna de tweede host. Voor een collector die je zelf hebt ingericht, stel je in plaats daarvan `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` in zijn omgeving in, waarbij `NAME` de **Hostnaam (host.name)** op de pagina **Instellingen** van de eerste host is.
:::

## Volgende stappen

:::cards
- [Hosts](/docs/telemetry/hosts): Installeer de beheerde OpenTelemetry Collector met één opdracht.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Configureer `otelcol-contrib` handmatig voor logs en aangepaste scrapers.
- [Hostmonitor](/docs/monitor/host-monitor): Waarschuw op CPU, geheugen, schijf, services en bare-metal BMC-hardware.
- [Aangepaste sondes](/docs/probe/custom-probe): Implementeer een aangepaste sonde binnen je privénetwerk.
:::
