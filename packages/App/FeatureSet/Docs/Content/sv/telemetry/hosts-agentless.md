# Värdar utan agent

Övervaka Linux-, FreeBSD-, OpenBSD- och Windows-servrar, SNMP-kompatibla värdar och enheter samt bare-metal BMC:er utan att installera programvara på målmaskinen. En OneUptime-sond samlar in data från varje värd med skrivskyddade kommandon och omvandlar det den läser till samma OpenTelemetry-mätvärden som [OpenTelemetry Collector](/docs/telemetry/hosts) skickar, så varje sida under **Värdar**, varje hälsostatusregel och varje mall för [Värdmonitor](/docs/monitor/host-monitor) fungerar på samma sätt.

:::cards
- [Insamlare eller sond?](#insamlare-eller-sond): Jämför agentlös polling med OpenTelemetry Collector.
- [Innan du börjar](#innan-du-börjar): Konfigurera en anpassad sond och skrivskyddade autentiseringsuppgifter med minsta möjliga behörighet.
- [Lägg till en värd utan agent](#lägg-till-en-värd-utan-agent): Skapa en autentiseringsprofil, testa anslutningen och lita på fingeravtrycket.
- [Felsökning](#felsökning): Lös fel med fingeravtryck, autentisering, behörigheter och nåbarhet.
:::

## Så fungerar det

```mermaid
flowchart TB
    OU["OneUptime"] -->|"frågar efter värdar<br/>var 10:e sekund"| P["Din sond"]
    P -->|"SSH, WinRM,<br/>SNMP eller Redfish"| H["Linux-, Windows-,<br/>SNMP- eller BMC-värd"]
    P -->|"OTLP-mätvärden<br/>över HTTPS"| OU
    OU --> V["Värdsidor, hälsa<br/>och värdmonitorer"]
```

Var 10:e sekund frågar din sond OneUptime efter värdar som står på tur för insamling samt väntande anslutningstester. För varje aktuell värd ansluter sonden över det konfigurerade protokollet med skrivskyddade frågor, översätter mätningarna till standardmässiga OpenTelemetry-mätvärden som `system.*`, `process.*`, `systemd.unit.state`, `windows.service.status` och `hw.*`, och laddar upp dem till OneUptime. Alla befintliga vyer under Värdar, hälsokontroller och larmmallar utvärderar dessa mätvärden på exakt samma sätt som för en värd som hanteras av en insamlare.

## Insamlare eller sond?

| | OpenTelemetry Collector | Sond (den här sidan) |
| --- | --- | --- |
| Programvara på värden | `otelcol-contrib` och `opampsupervisor` | Ingen |
| CPU, minne, disk, nätverk, processer, tjänster | Ingår | Det som [protokollet läser](#vad-varje-protokoll-läser) |
| Bare-metal-maskinvara (nätaggregat, fläktar, temperatur, RAID) | Ingår inte | Ingår (Redfish BMC) |
| Systemloggar, Windows händelseloggar, kontinuerlig profilering | Ingår | Ingår inte (byt till insamlare när som helst) |
| Nätverksriktning | Utgående HTTPS från varje värd | Inkommande från din sond till varje värd |
| Största rapport per insamling | Ingen gräns | 16 MiB |
| Passar bäst för | Produktionsvärdar som behöver loggar och djup telemetri | Låsta värdar, Windows-flottor, äldre enheter, bare-metal BMC:er |

Du kan växla vilken värd som helst mellan **Agentlös (sond)** och **OpenTelemetry Collector** när som helst på värdens sida **Inställningar** samtidigt som dess historik, monitorer, etiketter och ägare behålls.

### Vad varje protokoll läser

| | Linux (SSH) | FreeBSD / OpenBSD (SSH) | Windows (WinRM) | SNMP |
| --- | --- | --- | --- | --- |
| CPU, minne, swap, drifttid | Ja | Ja | Ja | Ja |
| Genomsnittlig belastning | Ja | Ja | Nej | Med `UCD-SNMP-MIB` |
| Utrymme på filsystem | Ja | Ja | Ja | Ja |
| Inoder i filsystem | Ja | Ja | Nej | Nej |
| Nätverkstrafik | Ja | Ja | Ja | Ja |
| Läsning och skrivning på diskar | Ja | Ja | Ja | Nej |
| Antal processer | Efter tillstånd | Efter tillstånd | Totalt | Totalt |
| Toppprocesser, när de är påslagna | Ja | Ja | Ja | Nej |
| Tjänster | systemd-enheter | Nej | Windows-tjänster | Nej |

Redfish läser hårdvaran i en server och inget av dess operativsystem. Med SSH och WinRM visas det som en värd inte gav, med orsaken, i resultatet av anslutningstestet och på värdens sida **Inställningar**.

## Innan du börjar

- **En sond som kan nå dina värdar.** Använd en [anpassad sond](/docs/probe/custom-probe) som är driftsatt i ditt privata nätverk. På OneUptime Cloud tar delade sonder aldrig emot värdars autentiseringsuppgifter. På en egen driftsatt installation kan även instansens egna sonder samla in data.
- **Skrivskyddade autentiseringsuppgifter för varje protokoll du planerar att använda.** Skapa ett dedikerat konto med minsta möjliga behörighet i stället för `root` eller en domänadministratör:

:::tabs
@tab Linux / BSD (SSH)
Skapa en dedikerad skrivskyddad användare utan `sudo`, lägg till den publika halvan av ett Ed25519-nyckelpar i dess `authorized_keys` och anteckna värdens SSH-fingeravtryck så att du kan verifiera det vid den första anslutningen:

```bash
sudo useradd --system --create-home --shell /bin/sh oneuptime
sudo -u oneuptime mkdir -p /home/oneuptime/.ssh
sudo -u oneuptime chmod 700 /home/oneuptime/.ssh
# Append your public key to /home/oneuptime/.ssh/authorized_keys with chmod 600
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

På FreeBSD och OpenBSD skapar du användaren som root med systemets egna kommandon:

```bash
# FreeBSD
pw useradd oneuptime -m -s /bin/sh
# OpenBSD
useradd -m -s /bin/sh oneuptime
# Both, with your public key in oneuptime.pub
install -d -o oneuptime -m 700 /home/oneuptime/.ssh
install -o oneuptime -m 600 oneuptime.pub /home/oneuptime/.ssh/authorized_keys
```

Över TCP-port `22` kör sonden bara kommandon som läser, och aldrig `sudo`:

- **Linux:** `uname`, `hostname`, `nproc`, `df`, `ps`, `systemctl`, `cat` och `head`. Den läser filer i `/proc` och `/etc/os-release`.
- **FreeBSD:** `uname`, `sysctl`, `df`, `swapinfo`, `netstat`, `iostat`, `ifconfig`, `ps`, `date`, `id` och `cat`.
- **OpenBSD:** `uname`, `sysctl`, `vmstat`, `systat`, `df`, `mount`, `swapctl`, `netstat`, `ifconfig`, `ps`, `date` och `cat`.

@tab Windows (WinRM)
Aktivera WinRM över HTTPS på TCP-port `5986` och skapa ett dedikerat lokalt konto eller Active Directory-konto. För CPU, minne, diskar, nätverk och processer behöver det inga administratörsrättigheter:

```powershell
winrm quickconfig -transport:https
Add-LocalGroupMember -Group "Remote Management Users" -Member "oneuptime"
Add-LocalGroupMember -Group "Performance Monitor Users" -Member "oneuptime"
```

Ge kontot behörigheterna **Enable Account** och **Remote Enable** i WMI-namnområdet `root\cimv2` via `wmimgmt.msc` (eller grupprincip i en domän). På en domänkontrollant är de två grupperna domänens grupper: Lägg till kontot med `Add-ADGroupMember`. Föredra **WinRM NTLM** (NTLMv2 över HTTPS `5986`) framför **WinRM Basic**.

Windows-tjänster kräver mer. Över nätverket listar Windows dem bara för en administratör på servern, eller för ett konto som har fått [rätten att lista och fråga dem](https://learn.microsoft.com/windows/win32/services/service-security-and-access-rights). Använd helst ett domänkonto: Över nätverket håller Windows inne en lokal administratörs rättigheter så länge `LocalAccountTokenFilterPolicy` inte är satt. Vill du klara dig utan tjänster stänger du av **Samla in tjänstetillstånd** under **Fler fält**, eller senare på värdens sida **Inställningar**.

@tab SNMP
Konfigurera `snmpd` på UDP-port `161` med en skrivskyddad SNMPv3-användare med `authPriv` (SHA-256- eller SHA-512-autentisering och AES-128- eller AES-256-kryptering). Använd SNMPv2c-communitysträngar endast i isolerade äldre nätverk:

```conf title="snmpd.conf"
rouser oneuptime priv
```

Sonden läser standard-OID:er från `SNMPv2-MIB`, `HOST-RESOURCES-MIB`, `UCD-SNMP-MIB` och `IF-MIB`.

@tab Bare-metal BMC (Redfish)
Skapa en användare med rollen **ReadOnly** i serverns BMC-webbgränssnitt (Dell iDRAC, HPE iLO, Supermicro BMC eller Lenovo XCC) som kan nås på TCP-port `443`.

Sonden anropar bara HTTP `GET`-slutpunkter under `/redfish/v1/` och skickar mätvärdena `hw.host.power_state`, `hw.host.health`, `hw.power`, `hw.power_supply.status`, `hw.temperature`, `hw.temperature.status`, `hw.fan.speed`, `hw.fan.status` och `hw.disk.status`, som fungerar med OneUptimes larmmallar för bare-metal-maskinvara.
:::

## Lägg till en värd utan agent

:::steps
### Skapa en autentiseringsprofil

Öppna **Produkter → Infrastruktur → Värdar → Konfiguration → Autentiseringsprofiler** och skapa en profil för ditt protokoll och din autentiseringsmetod. Spara en profil en gång och återanvänd den för så många värdar du vill.

### Öppna Lägg till värd

Öppna **Produkter → Infrastruktur → Värdar**, klicka på **Lägg till värd** och välj **Övervaka utan agent**.

### Välj protokoll, sond och profil

Välj **Linux / BSD (SSH)**, **Windows (WinRM / WMI)**, **SNMP** eller **Bare-metal BMC (Redfish)**. Ange värdens IP-adress eller värdnamn, välj din anpassade sond och välj autentiseringsprofilen. Öppna **Fler fält** för att ändra port, TLS-inställning eller insamlingsintervall (1 till 60 minuter), och vad som samlas in: **Samla in tjänstetillstånd** är på, och **Samla in toppprocesser** är av tills du slår på det.

### Testa anslutningen och lita på fingeravtrycket

Klicka på **Testa anslutningen**. Sonden ansluter till värden, verifierar autentiseringen och rapporterar identifierat operativsystem, CPU-kärnor, minne och filsystem. Den visar också vad den inte kunde läsa och varför, till exempel tjänster på en värd utan systemd, eller på Windows utan rätt till dem.

För SSH-värdar och självsignerade WinRM HTTPS- eller Redfish-certifikat stannar det första testet innan autentiseringsuppgifter skickas (eller misslyckas med certifikatvalideringen) och visar värdens SHA-256-fingeravtryck. Jämför fingeravtrycket mot värden och klicka på **Lita på det här fingeravtrycket och testa igen**.

### Spara och starta övervakning

Klicka på **Spara och starta övervakning**. Värden öppnas med sitt statuskort **Agentlös datainsamling (sond)** som visar **Samlar in** så snart den första insamlingen lyckas.
:::

## Lägg till många värdar på en gång

### Massimport (CSV eller lista)

Öppna **Lägg till värd → Övervaka utan agent** och byt till **Massimport (CSV / lista)** för att lägga till upp till 250 värdar i en omgång med gemensamt protokoll, gemensam sond och gemensam autentiseringsprofil. Klistra in en värd per rad eller en CSV med valfria kolumner:

```csv title="hosts.csv"
address,name,port,trusted_fingerprint
10.0.1.10,web-prod-01,22,
10.0.1.11,web-prod-02,22,SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU
10.0.1.12,db-prod-01,2222,
```

### Infrastruktur som kod (Terraform)

Både `HostCredentialProfile` och `Host` exponeras via OneUptimes API och Terraform-providern, med alla hemliga attribut markerade som endast skrivbara och känsliga:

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

## Säkerhet och fästning av fingeravtryck

- **Krypterade autentiseringsuppgifter som bara kan skrivas.** Lösenord, privata SSH-nycklar, SSH-lösenfraser, SNMP-communitysträngar och SNMPv3-nycklar krypteras i vila och returneras aldrig av API:et eller kontrollpanelen. De dekrypteras endast i minnet när de skickas över HTTPS till den tilldelade sonden.
- **Strikt identitetsfästning.** SSH-värdnycklar och TLS-certifikat (WinRM HTTPS och Redfish) accepteras aldrig blint. Fäst ett SHA-256-fingeravtryck en gång; om värdens nyckel eller certifikat ändras senare pausas insamlingen omedelbart med `HostKeyChanged` eller `CertificateChanged` tills du granskar det nya fingeravtrycket och klickar på **Lita på nytt fingeravtryck och försök igen**.
- **Automatiskt skydd mot utelåsning.** Vid `AuthenticationFailed` pausar OneUptime schemalagd polling omedelbart i stället för att fortsätta prova felaktiga uppgifter, vilket förhindrar utelåsning av Active Directory-konton och blockeringar i `fail2ban`. Åtgärda autentiseringsprofilen och klicka på **Försök igen**.

## Byt mellan en sond och insamlaren

Öppna vilken värds sida **Inställningar** som helst:

- På en agentlös värd klickar du på **Byt till insamlare** och kör sedan kommandot från värdens sida **Insamlare** på maskinen. Det installerar [OpenTelemetry Collector](/docs/telemetry/hosts) för loggar, Windows händelseloggar eller kontinuerlig profilering och säger vilken värd maskinen är (`--host-name`): Värden behåller sin historik, sina monitorer, etiketter och ägare, vad maskinen än kallar sig själv.
- På en värd med insamlare klickar du på **Byt till agentlös (sond)**, väljer protokoll, sond och autentiseringsprofil och stoppar insamlaren när den första sondinsamlingen lyckats.

## Referens

| Inställning | Standard | Gräns eller anteckningar |
| --- | --- | --- |
| Samla in var | 1 minut | Hela minuter från 1 till 60. En värd som läses mer sällan än var 5:e minut får statusen **Ingen rapportering** först när två mätningar i rad saknas, inte efter 15 minuter, och dess monitor [Host Stopped Reporting](/docs/monitor/host-monitor) väntar lika länge. |
| Samtidiga insamlingar per sond | 16 | Långsammare insamlingar staplas aldrig på hög |
| Största rapport per insamling | 16 MiB | Använd OpenTelemetry Collector för större värdar |
| Tidsgränser för anslutningstest | 90 sekunder att starta, 120 sekunder att köra | Upp till 10 aktiva tester per projekt |
| Insamlade toppprocesser | Inga förrän du slår på **Samla in toppprocesser**, därefter 25 | Från 1 till 100, med `maxProcesses` i värdens `collectionOptions` via API:et eller Terraform |
| Massimport av CSV | 1 batch | Upp till 250 värdar per import |

## Felsökning

:::details Värdnyckeln eller TLS-certifikatet är inte betrott eller har ändrats
När värden presenterar en ofäst SSH-nyckel (`HostKeyUntrusted`) eller ett självsignerat TLS-certifikat (`CertificateUntrusted`) verifierar du dess SHA-256-fingeravtryck på målmaskinen och markerar det som betrott i OneUptime. Om nyckeln eller certifikatet roterades (`HostKeyChanged` eller `CertificateChanged`) bekräftar du att rotationen var avsiktlig och klickar sedan på **Lita på nytt fingeravtryck och försök igen** på värdens sida **Inställningar**.
:::

:::details Autentiseringen misslyckades och insamlingen pausades
OneUptime pausar polling automatiskt vid `AuthenticationFailed` för att skydda mot utelåsningar i Active Directory och blockeringar i `fail2ban`. Kontrollera användarnamn, domän, nyckel eller SNMPv3-nycklar under **Värdar → Konfiguration → Autentiseringsprofiler** och klicka sedan på **Försök igen** på värdens sida **Inställningar**.
:::

:::details Åtkomst nekad vid läsning av mätvärden eller tjänster
Kontrollera att Linux-användaren kan läsa `/proc` och köra `systemctl list-units`, att Windows-kontot tillhör `Remote Management Users` och `Performance Monitor Users` med skrivskyddad åtkomst till `root\cimv2`, eller att Redfish-användaren har rollen **ReadOnly**. När bara en del nekas, till exempel Windows-tjänster, samlas resten in, och värdens sida **Inställningar** visar vad som saknas och varför.
:::

:::details Värden kan inte nås eller anslutningen tog för lång tid
Kontrollera att din anpassade sond kan nå målvärden på TCP `22` (SSH), TCP `5986` (WinRM HTTPS), UDP `161` (SNMP) eller TCP `443` (Redfish), och att värdens brandväggar tillåter trafik från sondens IP-adress.
:::

:::details Sonden plockade inte upp anslutningstestet
Kontrollera att din valda anpassade sond är ansluten och uppdaterad till en OneUptime-version som stöder agentlös värdinsamling. Ett test löper ut efter 90 sekunder om ingen sond gör anspråk på det.
:::

:::details En värd finns två gånger i listan efter bytet till insamlaren
Insamlaren installerades med ett kommando som inte säger vilken värd maskinen är, till exempel det under **Lägg till värd**, och maskinen kallar sig något annat än vad värden heter i OneUptime: till exempel `web-prod-01` och inte `web-prod-01.example.com`. Kör kommandot från den första värdens sida **Insamlare** på maskinen och ta sedan bort den andra värden. För en insamlare som du har satt upp själv anger du i stället `OTEL_RESOURCE_ATTRIBUTES=oneuptime.host.identifier=NAME` i dess miljö, där `NAME` är **Värdnamn (host.name)** på den första värdens sida **Inställningar**.
:::

## Nästa steg

:::cards
- [Värdar](/docs/telemetry/hosts): Installera den hanterade OpenTelemetry Collector med ett enda kommando.
- [Host OpenTelemetry Collector](/docs/telemetry/host-otel-collector): Konfigurera `otelcol-contrib` manuellt för loggar och anpassade skrapor.
- [Värdmonitor](/docs/monitor/host-monitor): Få larm om CPU, minne, disk, tjänster och bare-metal BMC-maskinvara.
- [Anpassade sonder](/docs/probe/custom-probe): Driftsätt en anpassad sond i ditt privata nätverk.
:::
