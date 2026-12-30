# Active Directory

Få beskjed når en domenekontroller eller en av tjenestene dens stopper, når domenekontrollere ikke lenger kopierer katalogen til hverandre, og når noen prøver å ta over domenet. Domenekontrollerne dine kjører samme innsamler som de andre Windows-vertene dine. OneUptimes standardkonfigurasjon leser det bare en domenekontroller har, så det er ingen konfigurasjon å skrive.

:::cards
- [Hva OneUptime forteller deg](#hva-oneuptime-forteller-deg): Hver feil i et domene, og varselet, monitoren eller regelen som melder den.
- [Sett det opp](#sett-det-opp): Seks steg, innsamleren først.
- [Sjekk fra nettverket](#sjekk-fra-nettverket): Katalogens port, sertifikat, DNS-oppføringer og klokke.
- [Prøv det](#prøv-det): Tre små tester som viser at det virker på domenet ditt.
:::

## Hva OneUptime forteller deg

| Hva som går galt | Hva som forteller deg det |
| --- | --- |
| En domenekontroller går ned, eller disken dens blir full | Varslene **Host Stopped Reporting** og **High Filesystem Usage** |
| En av tjenestene dens stopper, for eksempel Active Directory Domain Services, Kerberos, DNS eller Netlogon | Varselet **Windows Service Stopped** |
| Domenekontrollere kopierer ikke lenger katalogen eller gruppepolicyene til hverandre | [Et varsel om feilene de logger](#få-varsel-om-mislykket-replikering) |
| Katalogen tar ikke imot tilkoblinger, sertifikatet utløper, DNS-oppføringene er borte, eller klokken går feil | [Monitorer som sjekker fra nettverket](#sjekk-fra-nettverket) |
| Noen gjetter passord, kopierer passord-hashene eller endrer en administratorgruppe, en gruppepolicy eller et klareringsforhold | [Sikkerhetsregler](#slå-på-sikkerhetsreglene) |

> [!NOTE]
> OneUptime leser hendelsene og tellerne til en domenekontroller slik Microsoft dokumenterer dem. [Prøv det](#prøv-det) på ditt eget domene før du stoler på det.

## Før du begynner

- Domenekontrollere med Windows Server 2019 eller nyere, administratorrettigheter på hver av dem og utgående HTTPS fra dem til OneUptime-URL-en din.
- Rett til å redigere gruppepolicyen for domenekontrollerne dine, hvis en bestemmer [hva Windows registrerer](#bestem-hva-windows-registrerer).
- En [egendefinert sonde](/docs/probe/custom-probe) i samme nettverk, for [sjekkene fra nettverket](#sjekk-fra-nettverket).

## Sett det opp

:::steps
### Legg til domenekontrollerne dine

Åpne **Produkter → Infrastruktur → Verter**, velg **Legg til vert**, og velg **Windows**. Kjør kommandoen den viser, på hver domenekontroller, i PowerShell kjørt som administrator. [Legg til en vert](/docs/telemetry/hosts#legg-til-en-vert) forklarer alternativene.

Hver domenekontroller vises under **Verter**. I tillegg til det hver Windows-vert sender, sender den feil og advarsler fra hendelsesloggene Directory Service, DFS Replication og DNS Server og fem tall fra katalogen: LDAP-økter, bindinger og søk per sekund, hvor lang tid den siste vellykkede bindingen tok, og replikeringsoperasjonene som venter.

### Åpne dashbordet

Åpne **Produkter → Dashbord**, klikk **Opprett dashbord**, og velg **Active Directory Dashboard**. Det viser domenekontrollerne dine side om side: disse tallene, om katalogens tjenester kjører, feilene de logger, og hvem som har endret kontoer, grupper og policyer.

### Slå på varslene

Åpne en av domenekontrollerne under **Verter**, og deretter **Anbefalinger**. Velg **Flåtedekkende (Alle verter)**, merk **Host Stopped Reporting**, **High Filesystem Usage** og **Windows Service Stopped**, og opprett dem. Hver av dem er én monitor for alle vertene dine, også dem du legger til senere.

**Windows Service Stopped** overvåker tjenestene som starter med Windows. Kjør dette på en domenekontroller for å se hvilke av katalogens tjenester som gjør det:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Få varsel om mislykket replikering

En domenekontroller som ikke kan kopiere fra de andre, skriver det i hendelsesloggene sine med en av disse hendelsene:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Få varsel om dem med en [loggmonitor](/docs/monitor/logs-monitor):

1. Gå til **Monitorer**, og klikk **Opprett monitor**. Klikk **Flere monitortyper**, velg **Logger**, og skriv inn et navn.
2. Velg **En melding dukker opp**, og la **Meldingen inneholder** stå tomt.
3. Åpne **Flere felt**. Legg til attributtet `winlog.event_id` under **Filtrer etter attributter**, velg **samsvarer med**, og lim inn linjen ovenfor. Legg til `winlog.channel` på samme måte, med `Directory Service OR DFS Replication`: DNS-serveren har sin egen `4012`. Legg til `resource.host.name` under **Grupper etter attributter**.
4. Behold **Mer enn** `0` under **Når det skal varsles**, og sett **Tidsvindu** til **Siste 24 timer**.
5. Behold **Opprett et varsel** under **Hva som skjer**, og gi varselet tittelen `Active Directory replication fails on {{resource.host.name}}`.

Hver domenekontroller får sitt eget varsel, som løses når den ikke har logget noen av disse hendelsene på et døgn. Teksten i hendelsen sier hva som mislyktes, og Microsoft forklarer [hvordan du finner årsaken](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` og `4012` kommer fra DFS Replication, som kopierer gruppepolicyene.

### Slå på sikkerhetsreglene

Klikk **Slå på anbefalt** under **Produkter → Sikkerhetshendelser → Oversikt**. OneUptime finner deretter sikkerhetshendelser i loggene til vertene dine og sier fra når noen gjetter passord. Resten finner du under **Deteksjoner → Regelbibliotek**: Søk etter `Windows`, og klikk **Legg til** ved reglene du vil ha. Disse handler om domenet:

| Regel | Hva den forteller deg |
| --- | --- |
| **Password hashes of a Windows domain requested** | Noen ba om en kopi av hver passord-hash, slik domenekontrollere gjør seg imellom (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Noen samler billetter som passordene til tjenestekontoer kan knekkes ut fra (Kerberoasting) |
| **Group policy of a Windows domain changed** | Noen opprettet, endret, slettet eller koblet en gruppepolicy |
| **Windows account policy changed** | Noen endret reglene for passord eller for låsing av kontoer |
| **Trust of a Windows domain changed** | Noen la til, endret eller fjernet et klareringsforhold til et annet domene |
| **Windows auditing turned off** | Noen slo av noe av det Windows registrerer |
| **Member added to a Windows administrators group** | Noen ble administrator |
| **Windows account locked out** | En konto ble låst etter for mange feil passord |
| **Windows event log cleared** | Noen tømte Security- eller System-loggen |

### Bestem hva Windows registrerer

Reglene leser det Windows skriver i Security-loggen på hver domenekontroller. Windows Server lar to av innstillingene de trenger, stå av: endringer i katalogen og mislykkede Kerberos-pålogginger. Slå på de fire som bare betyr noe på en domenekontroller, i PowerShell kjørt som administrator:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Hvis en gruppepolicy bestemmer den avanserte overvåkingspolicyen på domenekontrollerne dine, eller du vil at en skal gjøre det, angir du det der i stedet, under **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows registrerer deretter [bare det gruppepolicyer nevner](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), så nevn alt reglene leser:

| Kategori | Innstillinger, og hva hver av dem skal registrere |
| --- | --- |
| Account Logon | Kerberos Authentication Service: feil. Kerberos Service Ticket Operations: vellykket |
| Account Management | Security Group Management: vellykket. User Account Management: vellykket og feil |
| DS Access | Directory Service Access: vellykket. Directory Service Changes: vellykket |
| Logon/Logoff | Logoff: vellykket. Logon: vellykket og feil |
| Policy Change | Authentication Policy Change: vellykket |

Security-loggen fylles da raskere og overskriver de eldste hendelsene når den er full: Gi den mer enn de 20 MB den starter med, hvis du ser tilbake i den. Det meste av den blir på domenekontrolleren. OneUptime tar ingen vellykkede nettverks- eller tjenestepålogginger, bare de Kerberos-billettene som kan knekkes, og ingen kopier av katalogen som domenekontrollere eller Microsoft Entra Connect (`MSOL_…`) tar.
:::

## Sjekk fra nettverket

En domenekontroller kan se frisk ut innenfra mens ingen når den. Legg til disse monitorene, sjekket av den egendefinerte sonden din:

| Hva som skal sjekkes | Monitor | Hva du skriver inn |
| --- | --- | --- |
| Katalogen svarer | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` og port `389`, med **Krev et LDAP-svar** slått på. Port `3268` er den globale katalogen, `88` er Kerberos |
| Sertifikatet for LDAP over TLS er gyldig og utløper ikke snart | [SSL-sertifikat](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. For et sertifikat fra din egen sertifiseringsinstans [endrer du kriteriene](/docs/monitor/ssl-certificate-monitor#feilsøking) |
| Datamaskiner finner domenekontrollerne | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, posttypen `SRV` og en domenekontroller som DNS-server |
| Klokken går riktig | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Standardkriteriene varsler ved ett sekund; Kerberos avviser pålogginger ved fem minutter |

## Prøv det

| Gjør dette | Hva som skjer |
| --- | --- |
| Stopp Active Directory Web Services, som bare administrasjonsverktøy bruker, på én domenekontroller i ti minutter: `Stop-Service ADWS`, deretter `Start-Service ADWS` | **Windows Service Stopped** åpner et varsel etter omtrent fem minutter og løser det når tjenesten kjører |
| Opprett en tom gruppepolicy, og slett den igjen | **Group policy of a Windows domain changed** åpner en sak |
| Logg på ti ganger innen fem minutter med feil passord, på én datamaskin og som en testkonto | **Brute force from one IP address** åpner en sak |

## Feilsøking

:::details Tallene fra katalogen forblir tomme på dashbordet
Domenekontrolleren kjører kanskje din egen innsamlerkonfigurasjon, som bare leser det den nevner: [Endre hva verter samler inn](/docs/telemetry/hosts#endre-hva-verter-samler-inn) sier hvilke mottakere du skal kopiere fra OneUptimes standard. Kjører den standarden, ser du i [innsamlerens logg](/docs/telemetry/hosts#sjekk-innsamleren-til-en-vert), som ved hver start sier hvilke logger og tellere den ikke fant.
:::

:::details Den tomme gruppepolicyen åpnet ingen sak
Se etter hendelsene for opprettelsen (`5137`) og slettingen (`5141`) på domenekontrolleren der du gjorde endringen:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Finnes det ingen, har ikke beholderen for gruppepolicyene noen overvåkingsoppføring. Slå på **View → Advanced Features** i **Active Directory Users and Computers**, og legg til en på **System → Policies** for **Everyone**, **Success**, på **This object and all descendant objects**. Microsoft viser [hvert klikk for hele domenet](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details En av tjenestene våre kopierer katalogen, og hver kopi åpner en sak
En sikkerhetskopiering eller en passordsynkronisering kan ha god grunn til å lese hashene. Åpne regelen **Password hashes of a Windows domain requested** under **Deteksjoner → Deteksjonsregler**, og utelat kontoen dens i **Sigma-regel (YAML)**:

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

## Neste steg

:::cards
- [Sikkerhetshendelser](/docs/telemetry/security-events): Søk i det domenekontrollerne dine har registrert, og skriv dine egne regler.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importer påloggingene og endringene fra skysiden av katalogen din.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importer varslene derfra, også dem fra Defender for Identity på domenekontrollerne dine.
- [Verter](/docs/telemetry/hosts): Endre hva vertene dine samler inn, og følg med på innsamlerne deres.
:::
