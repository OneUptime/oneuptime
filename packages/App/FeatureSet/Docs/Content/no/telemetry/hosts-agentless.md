# Verter uten agent

Overvåk Linux-, FreeBSD-, OpenBSD- og Windows-servere, SNMP-kompatible verter og nettverksenheter samt bare-metal BMC-er uten å installere programvare på målmaskinen. En OneUptime-sonde henter data fra hver vert ved hjelp av skrivebeskyttede kommandoer og konverterer det den samler inn til de samme OpenTelemetry-målingene som [OpenTelemetry Collector](/docs/telemetry/hosts) sender, slik at hver **Verter**-side, hver tilstandsregel og hver [Vertsmonitor](/docs/monitor/host-monitor)-mal fungerer på samme måte.

:::cards
- [Innsamler eller sonde?](#innsamler-eller-sonde): Sammenlign agentløs spørring med OpenTelemetry Collector.
- [Før du begynner](#før-du-begynner): Sett opp en egendefinert sonde og skrivebeskyttet legitimasjon med minste privilegier.
- [Legg til en vert uten agent](#legg-til-en-vert-uten-agent): Opprett en legitimasjonsprofil, test tilkoblingen og godkjenn fingeravtrykket.
- [Feilsøking](#feilsøking): Løs feil med fingeravtrykk, autentisering, tilgangsrettigheter og tilgjengelighet.
:::

## Slik fungerer det

```mermaid
flowchart TB
    OU["OneUptime"] -->|"spør etter verter<br/>hvert 10. sekund"| P["Sonden din"]
    P -->|"SSH, WinRM,<br/>SNMP eller Redfish"| H["Linux-, Windows-,<br/>SNMP- eller BMC-vert"]
    P -->|"OTLP-målinger<br/>over HTTPS"| OU
    OU --> V["Vertssider, tilstand<br/>og vertsmonitorer"]
```

Hvert 10. sekund spør sonden din OneUptime etter verter som står for tur til innsamling og ventende tilkoblingstester. For hver vert som står for tur, kobler sonden til over den konfigurerte protokollen med skrivebeskyttede spørringer, oversetter målingene til standard OpenTelemetry-målinger som `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` og `hw.*`, og laster dem opp til OneUptime. Alle eksisterende vertsvisninger, tilstandssjekker og varslingsmaler evaluerer disse målingene helt likt som for en innsamlerstyrt vert.

## Innsamler eller sonde?

| | OpenTelemetry Collector | Sonde (denne siden) |
| --- | --- | --- |
| Programvare på verten | `otelcol-contrib` og `opampsupervisor` | Ingen |
| CPU, minne, disk, nettverk, prosesser, tjenester | Inkludert | Det [protokollen leser](#hva-hver-protokoll-leser) |
| Bare-metal maskinvare (PSU, vifter, temperatur, RAID) | Ikke inkludert | Inkludert (Redfish BMC) |
| Systemlogger, Windows-hendelseslogger, kontinuerlige profiler | Inkludert | Ikke inkludert (bytt til innsamler når som helst) |
| Nettverksretning | Utgående HTTPS fra hver vert | Inngående fra sonden din til hver vert |
| Største rapport per innsamling | Ingen grense | 16 MiB |
| Passer best for | Produksjonsverter som trenger logger og dyp telemetri | Låste verter, Windows-flåter, eldre enheter, bare-metal BMC-er |

Du kan når som helst bytte en vert mellom **Agentløs (Sonde)** og **OpenTelemetry Collector** på vertens side **Innstillinger**, samtidig som du beholder historikk, monitorer, etiketter og eiere.

### Hva hver protokoll leser

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, minne, swap, oppetid | Ja | Ja | Ja | Ja |
| Gjennomsnittlig belastning | Ja | Ja | Nei | Med `UCD-SNMP-MIB` |
| Plass på filsystemer | Ja | Ja | Ja | Ja |
| Inoder i filsystemer | Ja | Ja | Nei | Nei |
| Nettverkstrafikk | Ja | Ja | Ja | Ja |
| Lesing og skriving på disker | Ja | Ja | Ja | Nei |
| Antall prosesser | Etter tilstand | Etter tilstand | Totalt | Totalt |
| Topprosesser, når de er slått på | Ja | Ja | Ja | Nei |
| Tjenester | systemd-enheter | Nei | Windows-tjenester | Nei |

Redfish leser maskinvaren til en server og ingenting av operativsystemet. Med SSH og WinRM vises det en vert ikke ga, med årsaken, i resultatet av tilkoblingstesten og på vertens side **Innstillinger**.

## Før du begynner

- **En sonde som kan nå vertene dine.** Bruk en [egendefinert sonde](/docs/probe/custom-probe) som er distribuert i det private nettverket ditt. På OneUptime Cloud mottar delte sonder aldri vertslegitimasjon. På en selvdriftet installasjon kan instansens egne sonder også samle inn data.
- **Skrivebeskyttet legitimasjon for hver protokoll du planlegger å bruke.** Opprett en dedikert konto med minste privilegier i stedet for `root` eller en domeneadministrator:

:::tabs
@tab Linux / BSD (SSH)
Opprett en dedikert skrivebeskyttet bruker uten `sudo`, legg til den offentlige halvdelen av et Ed25519-nøkkelpar i brukerens `authorized_keys`, og noter vertens SSH-fingeravtrykk slik at du kan bekrefte det ved første tilkobling:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

På FreeBSD og OpenBSD oppretter du brukeren som root med systemets egne kommandoer:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Over TCP-port `22` kjører sonden bare kommandoer som leser, og aldri `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` og `head`. Den leser filer i `/proc` og `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` og `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` og `cat`.

@tab Windows (WinRM)
Aktiver WinRM over HTTPS på TCP-port `5986`, og opprett en dedikert lokal konto eller Active Directory-konto. For CPU, minne, disker, nettverk og prosesser trenger den ingen administratorrettigheter:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Gi kontoen tillatelsene **Enable Account** og **Remote Enable** på WMI-navneområdet `root\cimv2` via `wmimgmt.msc` (eller via gruppepolicy i et domene). På en domenekontroller er de to gruppene domenets grupper: Legg til kontoen med `Add-ADGroupMember`. Foretrekk **WinRM NTLM** (NTLMv2 over HTTPS `5986`) fremfor **WinRM Basic**.

Windows-tjenester krever mer. Over nettverket viser Windows dem bare til en administrator på serveren, eller til en konto som har fått [rett til å liste og spørre dem](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Bruk helst en domenekonto: Over nettverket holder Windows rettighetene til en lokal administrator tilbake så lenge `LocalAccountTokenFilterPolicy` ikke er satt. Vil du klare deg uten tjenester, slår du av **Samle inn tjenestetilstander** under **Flere felt**, eller senere på vertens side **Innstillinger**.

@tab SNMP
Konfigurer `snmpd` på UDP-port `161` med en skrivebeskyttet SNMPv3 `authPriv`-bruker (SHA-256- eller SHA-512-autentisering og AES-128- eller AES-256-kryptering). Bruk SNMPv2c-fellesskapsstrenger bare på isolerte eldre nettverk:

```conf title="snmpd.conf"
rouser oneuptime priv
```

Sonden leser standard OID-er fra `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` og `IF-MIB`.

@tab Bare-metal BMC (Redfish)
Opprett en **ReadOnly**-bruker i nettgrensesnittet til serverens BMC (Dell iDRAC, HPE iLO, Supermicro BMC eller Lenovo XCC) som er tilgjengelig på TCP-port `443`.

Sonden kaller bare HTTP `GET`-endepunkter under `/redfish/v1/` og sender ut målingene `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` og `hw.disk.status`, som fungerer med OneUptimes bare-metal varslingsmaler.
:::

## Legg til en vert uten agent

:::steps
### Opprett en legitimasjonsprofil

Åpne **Produkter → Infrastruktur → Verter → Konfigurasjon → Legitimasjonsprofiler** og opprett en profil for protokollen og autentiseringsmetoden din. Lagre en profil én gang og gjenbruk den på så mange verter du trenger.

### Åpne Legg til vert

Åpne **Produkter → Infrastruktur → Verter**, klikk på **Legg til vert** og velg **Overvåk uten agent**.

### Velg protokoll, sonde og profil

Velg **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** eller **Bare-metal BMC (Redfish)**. Skriv inn vertens IP-adresse eller vertsnavn, velg din egendefinerte sonde og velg legitimasjonsprofilen. Åpne **Flere felt** for å endre port, TLS-innstilling eller innsamlingsintervall (1 til 60 minutter), og hva som samles inn: **Samle inn tjenestetilstander** er på, og **Samle inn topprosesser** er av til du slår det på.

### Test tilkoblingen og godkjenn fingeravtrykket

Klikk på **Test tilkobling**. Sonden kobler til verten, verifiserer autentiseringen og rapporterer oppdaget operativsystem, CPU-kjerner, minne og filsystemer. Den viser også hva den ikke kunne lese, og hvorfor, for eksempel tjenester på en vert uten systemd, eller på Windows uten rett til dem.

For SSH-verter og selvsignerte WinRM HTTPS- eller Redfish-sertifikater stopper den første testen før legitimasjon sendes (eller feiler på sertifikatvalidering) og viser vertens SHA-256-fingeravtrykk. Bekreft fingeravtrykket mot verten og klikk på **Stol på dette fingeravtrykket og test på nytt**.

### Lagre og start overvåking

Klikk på **Lagre og start overvåking**. Verten åpnes med statuskortet **Agentløs datainnsamling (Sonde)** som viser **Samler inn** så snart den første spørringen lykkes.
:::

## Legg til mange verter samtidig

### Masseimport (CSV eller liste)

Åpne **Legg til vert → Overvåk uten agent** og bytt til **Masseimport (CSV / liste)** for å legge til opptil 250 verter i én pulje med delt protokoll, sonde og legitimasjonsprofil. Lim inn én vert per linje eller en CSV med valgfrie kolonner:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastruktur som kode (Terraform)

Både `HostCredentialProfile` og `Host` er tilgjengelige gjennom OneUptime-API-et og Terraform-provideren, med alle hemmelige attributter merket som bare skrivbare og sensitive:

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

## Sikkerhet og låsing av fingeravtrykk

- **Kryptert legitimasjon som bare kan skrives.** Passord, private SSH-nøkler, SSH-passordfraser, SNMP-fellesskapsstrenger og SNMPv3-nøkler krypteres ved lagring og returneres aldri av API-et eller dashbordet. De dekrypteres i minnet bare når de sendes over HTTPS til den tildelte sonden.
- **Streng identitetslåsing.** SSH-vertsnøkler og TLS-sertifikater (WinRM HTTPS og Redfish) godtas aldri blindt. Lås et SHA-256-fingeravtrykk én gang; hvis vertens nøkkel eller sertifikat endres senere, settes innsamlingen umiddelbart på pause med `HostKeyChanged` eller `CertificateChanged` til du har gått gjennom det nye fingeravtrykket og klikket på **Stol på nytt fingeravtrykk og prøv igjen**.
- **Automatisk beskyttelse mot kontolåsing.** Ved `AuthenticationFailed` setter OneUptime planlagt innsamling umiddelbart på pause i stedet for å prøve feil legitimasjon på nytt, noe som hindrer Active Directory-kontolåsinger og `fail2ban`-utestengelser. Rett legitimasjonsprofilen og klikk på **Prøv igjen**.

## Bytt mellom en sonde og innsamleren

Åpne siden **Innstillinger** for en vert:

- På en agentløs vert klikker du på **Bytt til innsamler** og kjører deretter kommandoen fra vertens side **Innsamler** på maskinen. Den installerer [OpenTelemetry Collector](/docs/telemetry/hosts) for logger, Windows-hendelseslogger eller kontinuerlig profilering og sier hvilken vert maskinen er (`--host-name`): Verten beholder historikk, monitorer, etiketter og eiere, uansett hva maskinen kaller seg selv.
- På en innsamlervert klikker du på **Bytt til Agentløs (Sonde)**, velger protokoll, sonde og legitimasjonsprofil, og stopper innsamleren så snart sondens første spørring lykkes.

## Referanse

| Innstilling | Standard | Grense eller merknader |
| --- | --- | --- |
| Samle inn hvert | 1 minutt | Hele minutter fra 1 til 60. En vert som leses sjeldnere enn hvert 5. minutt, får først statusen **Rapporterer ikke** når to målinger på rad mangler, ikke etter 15 minutter, og monitoren [Host Stopped Reporting](/docs/monitor/host-monitor) venter like lenge. |
| Samtidige innsamlinger per sonde | 16 | Tregere innsamlinger hoper seg aldri opp |
| Største rapport per innsamling | 16 MiB | Bruk OpenTelemetry Collector for større verter |
| Tidsavbrudd for tilkoblingstester | 90 sekunder for å starte, 120 sekunder for å kjøre | Opptil 10 aktive tester per prosjekt |
| Topprosesser som samles inn | Ingen før du slår på **Samle inn topprosesser**, deretter 25 | Fra 1 til 100, med `maxProcesses` i vertens `collectionOptions` via API-et eller Terraform |
| Masseimport med CSV | 1 pulje | Opptil 250 verter per import |

## Feilsøking

:::details Vertsnøkkelen eller TLS-sertifikatet er ikke klarert eller har endret seg
Når verten presenterer en ulåst SSH-nøkkel (`HostKeyUntrusted`) eller et selvsignert TLS-sertifikat (`CertificateUntrusted`), bekrefter du SHA-256-fingeravtrykket på målmaskinen og godkjenner det i OneUptime. Hvis nøkkelen eller sertifikatet ble rotert (`HostKeyChanged` eller `CertificateChanged`), bekrefter du at rotasjonen var tilsiktet, og klikker deretter på **Stol på nytt fingeravtrykk og prøv igjen** på vertens side **Innstillinger**.
:::

:::details Autentisering mislyktes og innsamlingen ble satt på pause
OneUptime setter spørringen automatisk på pause ved `AuthenticationFailed` for å beskytte mot Active Directory-kontolåsinger og `fail2ban`-utestengelser. Sjekk brukernavn, domene, nøkkel eller SNMPv3-nøkler under **Verter → Konfigurasjon → Legitimasjonsprofiler**, og klikk deretter på **Prøv igjen** på vertens side **Innstillinger**.
:::

:::details Tilgang nektet ved lesing av målinger eller tjenester
Kontroller at Linux-brukeren kan lese `/proc` og kjøre `systemctl list-units`, at Windows-kontoen tilhører `Remote Management Users` og `Performance Monitor Users` med skrivebeskyttet tilgang til `root\cimv2`, eller at Redfish-brukeren har rollen **ReadOnly**. Når bare en del avvises, for eksempel Windows-tjenester, samles resten inn, og vertens side **Innstillinger** viser hva som mangler, og hvorfor.
:::

:::details Verten kan ikke nås eller tilkoblingen fikk tidsavbrudd
Bekreft at den egendefinerte sonden din kan nå målverten på TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) eller TCP `443` (Redfish), og at brannmurene på verten tillater trafikk fra sondens IP-adresse.
:::

:::details Sonden plukket ikke opp tilkoblingstesten
Sjekk at den valgte egendefinerte sonden er tilkoblet og oppdatert til en OneUptime-utgivelse som støtter agentløs vertsinnsamling. En test utløper etter 90 sekunder hvis ingen sonde tar den.
:::

:::details En vert står to ganger i listen etter at den ble byttet til innsamleren
Innsamleren ble installert med en kommando som ikke sier hvilken vert maskinen er, for eksempel den under **Legg til vert**, og maskinen kaller seg noe annet enn det verten heter i OneUptime: for eksempel `web-prod-01` og ikke `web-prod-01.example.com`. Kjør kommandoen fra den første vertens side **Innsamler** på maskinen, og slett deretter den andre verten. For en innsamler du har satt opp selv, angir du i stedet `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` i miljøet dens, der `NAME` er **Vertsnavn (host.name)** på den første vertens side **Innstillinger**.
:::

## Neste steg

:::cards
- [Verter](/docs/telemetry/hosts): Installer den administrerte OpenTelemetry Collector med én kommando.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Konfigurer `otelcol-contrib` manuelt for logger og egendefinerte skrapere.
- [Vertsmonitor](/docs/monitor/host-monitor): Varsle på CPU, minne, disk, tjenester og bare-metal BMC-maskinvare.
- [Egendefinerte sonder](/docs/probe/custom-probe): Distribuer en egendefinert sonde i det private nettverket ditt.
:::
