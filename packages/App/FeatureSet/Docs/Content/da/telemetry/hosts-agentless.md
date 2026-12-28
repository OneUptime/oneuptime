# Værter uden agent

Overvåg Linux-, FreeBSD-, OpenBSD- og Windows-servere, SNMP-kompatible værter og apparater samt bare-metal-BMC'er uden at installere software på målmaskinen. En OneUptime-sonde forespørger hver vært med kommandoer med kun læseadgang og omdanner de indsamlede data til de samme OpenTelemetry-metrikker, som [OpenTelemetry Collector](/docs/telemetry/hosts) sender, så hver side under **Værter**, hver tilstandsregel og hver skabelon i [Værtsmonitor](/docs/monitor/host-monitor) fungerer på nøjagtig samme måde.

:::cards
- [Collector eller sonde?](#collector-eller-sonde): Sammenlign agentløs indsamling med OpenTelemetry Collector.
- [Før du starter](#før-du-starter): Opsæt en brugerdefineret sonde og legitimationsoplysninger med kun læseadgang og mindst mulige rettigheder.
- [Tilføj en vært uden agent](#tilføj-en-vært-uden-agent): Opret en legitimationsprofil, test forbindelsen, og godkend fingeraftrykket.
- [Fejlfinding](#fejlfinding): Løs fejl med fingeraftryk, godkendelse, rettigheder og netværksforbindelse.
:::

## Sådan fungerer det

```mermaid
flowchart TB
    OU["OneUptime"] -->|"poller planlagte værter<br/>hvert 10. sekund"| P["Din sonde"]
    P -->|"SSH, WinRM,<br/>SNMP eller Redfish"| H["Linux-, Windows-,<br/>SNMP- eller BMC-vært"]
    P -->|"OTLP-metrikker<br/>over HTTPS"| OU
    OU --> V["Værtssider, tilstand<br/>og værtsmonitorer"]
```

Hvert 10. sekund spørger din sonde OneUptime om værter, der skal indsamles fra, og afventende forbindelsestests. For hver planlagt vært opretter sonden forbindelse over den konfigurerede protokol med forespørgsler med kun læseadgang, oversætter målingerne til standard OpenTelemetry-metrikkerne `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` og `hw.*` og sender dem til OneUptime. Alle eksisterende værtsvisninger, tilstandstjek og advarselsskabeloner vurderer disse metrikker på samme måde som for en vært med collector.

## Collector eller sonde?

| | OpenTelemetry Collector | Sonde (denne side) |
| --- | --- | --- |
| Software på værten | `otelcol-contrib` og `opampsupervisor` | Ingen |
| CPU, hukommelse, disk, netværk, processer, tjenester | Inkluderet | Det, [protokollen læser](#hvad-hver-protokol-læser) |
| Bare-metal-hardware (strømforsyning, blæsere, temperatur, RAID) | Ikke inkluderet | Inkluderet (Redfish BMC) |
| Systemlogs, Windows-hændelseslogs, løbende profilering | Inkluderet | Ikke inkluderet (skift til Collector når som helst) |
| Netværksretning | Udgående HTTPS fra hver vært | Indgående fra din sonde til hver vært |
| Største rapport pr. indsamling | Ingen grænse | 16 MiB |
| Bedst egnet til | Produktionsværter med behov for logs og dyb telemetri | Låste værter, Windows-flåder, ældre apparater, bare-metal-BMC'er |

Du kan til enhver tid skifte en vært mellem **Agentløs (sonde)** og **OpenTelemetry Collector** på værtens side **Indstillinger**, samtidig med at dens historik, monitorer, etiketter og ejere bevares.

### Hvad hver protokol læser

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, hukommelse, swap, oppetid | Ja | Ja | Ja | Ja |
| Gennemsnitlig belastning | Ja | Ja | Nej | Med `UCD-SNMP-MIB` |
| Plads på filsystemer | Ja | Ja | Ja | Ja |
| Inodes i filsystemer | Ja | Ja | Nej | Nej |
| Netværkstrafik | Ja | Ja | Ja | Ja |
| Læsning og skrivning på diske | Ja | Ja | Ja | Nej |
| Antal processer | Efter tilstand | Efter tilstand | I alt | I alt |
| Topprocesser, når de er slået til | Ja | Ja | Ja | Nej |
| Tjenester | systemd-enheder | Nej | Windows-tjenester | Nej |

Redfish læser en servers hardware og intet af dens operativsystem. Ved SSH og WinRM vises det, som en vært ikke gav, med årsagen i resultatet af forbindelsestesten og på værtens side **Indstillinger**.

## Før du starter

- **En sonde, der kan nå dine værter.** Brug en [brugerdefineret sonde](/docs/probe/custom-probe) udrullet i dit private netværk. På OneUptime Cloud modtager delte sonder aldrig værtslegitimationsoplysninger. På en selvhostet installation kan din egen instans' sonder også indsamle data.
- **Legitimationsoplysninger med kun læseadgang til hver protokol, du vil bruge.** Opret en dedikeret konto med mindst mulige rettigheder i stedet for `root` eller en domæneadministrator:

:::tabs
@tab Linux / BSD (SSH)
Opret en dedikeret bruger med kun læseadgang uden `sudo`, tilføj den offentlige del af et Ed25519-nøglepar til brugerens `authorized_keys`, og notér værtens SSH-fingeraftryk, så du kan verificere det ved første forbindelse:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

På FreeBSD og OpenBSD opretter du brugeren som root med systemets egne kommandoer:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Over TCP-port `22` kører sonden kun kommandoer, der læser, og aldrig `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` og `head`. Den læser filer i `/proc` og `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` og `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` og `cat`.

@tab Windows (WinRM)
Aktivér WinRM over HTTPS på TCP-port `5986`, og opret en dedikeret lokal eller Active Directory-konto. Til CPU, hukommelse, diske, netværk og processer kræver den ingen administratorrettigheder:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Giv kontoen rettighederne **Enable Account** og **Remote Enable** på WMI-navneområdet `root\cimv2` via `wmimgmt.msc` (eller gruppepolitik på tværs af et domæne). På en domænecontroller er de to grupper domænets grupper: Tilføj kontoen med `Add-ADGroupMember`. Foretræk **WinRM NTLM** (NTLMv2 over HTTPS `5986`) frem for **WinRM Basic**.

Windows-tjenester kræver mere. Over netværket viser Windows dem kun til en administrator på serveren eller til en konto, der har fået [ret til at liste og forespørge dem](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Brug helst en domænekonto: Over netværket holder Windows en lokal administrators rettigheder tilbage, så længe `LocalAccountTokenFilterPolicy` ikke er sat. Vil du undvære tjenester, så slå **Indsaml tjenestetilstande** fra under **Flere felter** eller senere på værtens side **Indstillinger**.

@tab SNMP
Konfigurér `snmpd` på UDP-port `161` med en SNMPv3 `authPriv`-bruger med kun læseadgang (SHA-256- eller SHA-512-godkendelse og AES-128- eller AES-256-kryptering). Brug kun SNMPv2c community-strenge på isolerede ældre netværk:

```conf title="snmpd.conf"
rouser oneuptime priv
```

Sonden læser standard-OID'erne `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` og `IF-MIB`.

@tab Bare-metal-BMC (Redfish)
Opret en **ReadOnly**-bruger i serverens BMC-webgrænseflade (Dell iDRAC, HPE iLO, Supermicro BMC eller Lenovo XCC), som kan nås på TCP-port `443`.

Sonden kalder kun HTTP `GET`-slutpunkter under `/redfish/v1/` og udsender metrikkerne `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` og `hw.disk.status`, som virker med OneUptimes advarselsskabeloner til bare-metal.
:::

## Tilføj en vært uden agent

:::steps
### Opret en legitimationsprofil

Åbn **Produkter → Infrastruktur → Værter → Konfiguration → Legitimationsprofiler**, og opret en profil til din protokol og godkendelsesmetode. Gem en profil én gang, og genbrug den på så mange værter, du har brug for.

### Åbn Tilføj vært

Åbn **Produkter → Infrastruktur → Værter**, klik på **Tilføj vært**, og vælg **Overvåg uden agent**.

### Vælg protokol, sonde og profil

Vælg **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** eller **Bare-Metal BMC (Redfish)**. Indtast værtens IP-adresse eller værtsnavn, vælg din brugerdefinerede sonde, og vælg legitimationsprofilen. Åbn **Flere felter** for at ændre port, TLS-indstilling eller indsamlingsinterval (1 til 60 minutter), og hvad der indsamles: **Indsaml tjenestetilstande** er slået til, og **Indsaml topprocesser** er slået fra, indtil du slår det til.

### Test forbindelsen, og godkend fingeraftrykket

Klik på **Test forbindelse**. Sonden forbinder til værten, verificerer godkendelsen og rapporterer det registrerede operativsystem, CPU-kerner, hukommelse og filsystemer. Den viser også, hvad den ikke kunne læse, og hvorfor, for eksempel tjenester på en vært uden systemd eller på Windows uden retten til dem.

For SSH-værter og selvsignerede WinRM HTTPS- eller Redfish-certifikater stopper den første test, før legitimationsoplysninger sendes (eller mislykkes ved certifikatvalidering), og viser værtens SHA-256-fingeraftryk. Sammenlign fingeraftrykket med værten, og klik på **Hav tillid til dette fingeraftryk og test igen**.

### Gem, og start overvågning

Klik på **Gem og start overvågning**. Værten åbner med sit statuskort for **Agentløs dataindsamling (sonde)**, som viser **Indsamler**, så snart den første indsamling lykkes.
:::

## Tilføj mange værter på én gang

### Masseimport (CSV eller liste)

Åbn **Tilføj vært → Overvåg uden agent**, og skift til **Masseimport (CSV / liste)** for at oprette op til 250 værter i én omgang med en fælles protokol, sonde og legitimationsprofil. Indsæt én vært pr. linje eller en CSV-fil med valgfri kolonner:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastruktur som kode (Terraform)

Både `HostCredentialProfile` og `Host` er tilgængelige via OneUptime-API'et og Terraform-udbyderen, hvor alle hemmelige attributter er markeret som kun til skrivning (write-only) og følsomme:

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

## Sikkerhed og fastlåsning af fingeraftryk

- **Krypterede legitimationsoplysninger, der kun kan skrives.** Adgangskoder, private SSH-nøgler, SSH-adgangssætninger, SNMP community-strenge og SNMPv3-nøgler krypteres i hvile og returneres aldrig af API'et eller dashboardet. De dekrypteres kun i hukommelsen, når de sendes over HTTPS til den tildelte sonde.
- **Streng identitetsfastlåsning.** SSH-værtsnøgler og TLS-certifikater (WinRM HTTPS og Redfish) accepteres aldrig blindt. Fastlås et SHA-256-fingeraftryk én gang; hvis værtens nøgle eller certifikat ændrer sig senere, sættes indsamlingen straks på pause med `HostKeyChanged` eller `CertificateChanged`, indtil du gennemgår det nye fingeraftryk og klikker på **Hav tillid til nyt fingeraftryk og prøv igen**.
- **Automatisk beskyttelse mod kontospærring.** Ved `AuthenticationFailed` sætter OneUptime straks planlagt indsamling på pause i stedet for at genforsøge forkerte legitimationsoplysninger, hvilket forhindrer Active Directory-kontospærringer og `fail2ban`-udelukkelser. Ret legitimationsprofilen, og klik på **Prøv igen**.

## Skift mellem en sonde og collectoren

Åbn en værts side **Indstillinger**:

- På en agentløs vært skal du klikke på **Skift til Collector** og derefter køre kommandoen fra værtens side **Collector** på maskinen. Den installerer [OpenTelemetry Collector](/docs/telemetry/hosts) til logs, Windows-hændelseslogs eller løbende profilering og siger, hvilken vært maskinen er (`--host-name`): Værten beholder sin historik, sine monitorer, etiketter og ejere, uanset hvad maskinen kalder sig selv.
- På en vært med collector skal du klikke på **Skift til agentløs (sonde)**, vælge protokol, sonde og legitimationsprofil og stoppe collectoren, når den første indsamling fra sonden lykkes.

## Reference

| Indstilling | Standard | Grænse eller bemærkninger |
| --- | --- | --- |
| Indsaml hver | 1 minut | Hele minutter fra 1 til 60. En vært, der læses sjældnere end hvert 5. minut, får først status **Rapporterer ikke**, når to målinger i træk mangler, og ikke efter 15 minutter, og dens monitor [Host Stopped Reporting](/docs/monitor/host-monitor) venter lige så længe. |
| Samtidige indsamlinger pr. sonde | 16 | Langsommere indsamlinger hober sig aldrig op |
| Største rapport pr. indsamling | 16 MiB | Brug OpenTelemetry Collector til større værter |
| Timeouts for forbindelsestest | 90 sekunder til start, 120 sekunder til kørsel | Op til 10 aktive tests pr. projekt |
| Indsamlede topprocesser | Ingen, før du slår **Indsaml topprocesser** til, derefter 25 | Fra 1 til 100, med `maxProcesses` i værtens `collectionOptions` via API'et eller Terraform |
| Masseimport via CSV | 1 batch | Op til 250 værter pr. import |

## Fejlfinding

:::details Værtsnøgle eller TLS-certifikat er ikke godkendt eller er ændret
Når værten præsenterer en ikke-fastlåst SSH-nøgle (`HostKeyUntrusted`) eller et selvsigneret TLS-certifikat (`CertificateUntrusted`), skal du verificere dens SHA-256-fingeraftryk på målmaskinen og godkende det i OneUptime. Hvis nøglen eller certifikatet blev roteret (`HostKeyChanged` eller `CertificateChanged`), skal du bekræfte, at rotationen var tilsigtet, og derefter klikke på **Hav tillid til nyt fingeraftryk og prøv igen** på værtens side **Indstillinger**.
:::

:::details Godkendelse mislykkedes, og indsamlingen blev sat på pause
OneUptime sætter automatisk indsamling på pause ved `AuthenticationFailed` for at beskytte mod Active Directory-kontospærringer og `fail2ban`-udelukkelser. Kontrollér brugernavn, domæne, nøgle eller SNMPv3-nøgler under **Værter → Konfiguration → Legitimationsprofiler**, og klik derefter på **Prøv igen** på værtens side **Indstillinger**.
:::

:::details Adgang nægtet ved læsning af metrikker eller tjenester
Kontrollér, at Linux-brugeren kan læse `/proc` og køre `systemctl list-units`, at Windows-kontoen er medlem af `Remote Management Users` og `Performance Monitor Users` med kun læseadgang til `root\cimv2`, eller at Redfish-brugeren har rollen **ReadOnly**. Når kun en del afvises, for eksempel Windows-tjenester, indsamles resten, og værtens side **Indstillinger** viser, hvad der mangler, og hvorfor.
:::

:::details Værten kan ikke nås, eller forbindelsen fik timeout
Bekræft, at din brugerdefinerede sonde kan nå målværten på TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) eller TCP `443` (Redfish), og at værtens firewalls tillader trafik fra sondens IP-adresse.
:::

:::details Sonden hentede ikke forbindelsestesten
Kontrollér, at den valgte brugerdefinerede sonde er forbundet og opdateret til en OneUptime-udgivelse, der understøtter agentløs værtsindsamling. En test udløber efter 90 sekunder, hvis ingen sonde tager den.
:::

:::details En vært står to gange på listen, efter at den blev skiftet til collectoren
Collectoren blev installeret med en kommando, der ikke siger, hvilken vært maskinen er, for eksempel den under **Tilføj vært**, og maskinen kalder sig selv noget andet, end værten hedder i OneUptime: for eksempel `web-prod-01` og ikke `web-prod-01.example.com`. Kør kommandoen fra den første værts side **Collector** på maskinen, og slet derefter den anden vært. For en collector, du selv har sat op, angiver du i stedet `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` i dens miljø, hvor `NAME` er **Værtsnavn (host.name)** på den første værts side **Indstillinger**.
:::

## Næste trin

:::cards
- [Værter](/docs/telemetry/hosts): Installér den administrerede OpenTelemetry Collector med én kommando.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Konfigurér `otelcol-contrib` manuelt til logs og brugerdefinerede scrapere.
- [Værtsmonitor](/docs/monitor/host-monitor): Få advarsler om CPU, hukommelse, disk, tjenester og bare-metal-BMC-hardware.
- [Brugerdefineret sonde](/docs/probe/custom-probe): Udrul en brugerdefineret sonde i dit private netværk.
:::
