# Active Directory

Få besked, når en domænecontroller eller en af dens tjenester stopper, når domænecontrollere ikke længere kopierer kataloget til hinanden, og når nogen prøver at overtage domænet. Dine domænecontrollere kører den samme collector som dine andre Windows-værter. OneUptimes standardkonfiguration læser det, som kun en domænecontroller har, så der er ingen konfiguration at skrive.

:::cards
- [Hvad OneUptime fortæller dig](#hvad-oneuptime-fortæller-dig): Hver fejl i et domæne og den advarsel, monitor eller regel, der melder den.
- [Sæt det op](#sæt-det-op): Seks trin, collectoren først.
- [Tjek fra netværket](#tjek-fra-netværket): Katalogets port, certifikat, DNS-poster og ur.
- [Prøv det](#prøv-det): Tre små test, der viser, at det virker på dit domæne.
:::

## Hvad OneUptime fortæller dig

| Hvad der går galt | Hvad der fortæller dig det |
| --- | --- |
| En domænecontroller går ned, eller dens disk løber fuld | Advarslerne **Host Stopped Reporting** og **High Filesystem Usage** |
| En af dens tjenester stopper, f.eks. Active Directory Domain Services, Kerberos, DNS eller Netlogon | Advarslen **Windows Service Stopped** |
| Domænecontrollere kopierer ikke længere kataloget eller dets gruppepolitikker til hinanden | [En advarsel om de fejl, de logger](#få-en-advarsel-om-mislykket-replikering) |
| Kataloget tager ikke imod forbindelser, dets certifikat udløber, dets DNS-poster er væk, eller dets ur går forkert | [Monitorer, der tjekker fra netværket](#tjek-fra-netværket) |
| Nogen gætter adgangskoder, kopierer hashene af adgangskoderne eller ændrer en administratorgruppe, en gruppepolitik eller et tillidsforhold | [Sikkerhedsregler](#slå-sikkerhedsreglerne-til) |

> [!NOTE]
> OneUptime læser en domænecontrollers hændelser og tællere, som Microsoft dokumenterer dem. [Prøv det](#prøv-det) på dit eget domæne, før du stoler på det.

## Før du starter

- Domænecontrollere med Windows Server 2019 eller nyere, administratorrettigheder på hver af dem og udgående HTTPS fra dem til din OneUptime-URL.
- Ret til at redigere gruppepolitikken for dine domænecontrollere, hvis en bestemmer, [hvad Windows registrerer](#bestem-hvad-windows-registrerer).
- En [brugerdefineret sonde](/docs/probe/custom-probe) i det samme netværk til [tjekkene fra netværket](#tjek-fra-netværket).

## Sæt det op

:::steps
### Tilføj dine domænecontrollere

Åbn **Produkter → Infrastruktur → Værter**, vælg **Tilføj vært**, og vælg **Windows**. Kør kommandoen, den viser, på hver domænecontroller i PowerShell kørt som administrator. [Tilføj en vært](/docs/telemetry/hosts#tilføj-en-vært) forklarer dens indstillinger.

Hver domænecontroller vises under **Værter**. Ud over det, som hver Windows-vært sender, sender den fejl og advarsler fra sine hændelseslogfiler Directory Service, DFS Replication og DNS Server og fem tal fra kataloget: LDAP-sessioner, bindinger og søgninger pr. sekund, hvor lang tid den seneste vellykkede binding tog, og de replikeringshandlinger, der venter.

### Åbn dashboardet

Åbn **Produkter → Dashboards**, klik på **Opret dashboard**, og vælg **Active Directory Dashboard**. Det viser dine domænecontrollere side om side: disse tal, om katalogets tjenester kører, de fejl, de logger, og hvem der har ændret konti, grupper og politikker.

### Slå advarslerne til

Åbn en af domænecontrollerne under **Værter** og derefter dens **Anbefalinger**. Vælg **Flådedækkende (Alle værter)**, markér **Host Stopped Reporting**, **High Filesystem Usage** og **Windows Service Stopped**, og opret dem. Hver af dem er én monitor for alle dine værter, også dem, du tilføjer senere.

**Windows Service Stopped** overvåger de tjenester, der starter med Windows. Kør dette på en domænecontroller for at se, hvilke af katalogets tjenester der gør det:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Få en advarsel om mislykket replikering

En domænecontroller, der ikke kan kopiere fra de andre, skriver det i sine hændelseslogfiler med en af disse hændelser:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Få en advarsel om dem med en [logmonitor](/docs/monitor/logs-monitor):

1. Gå til **Monitorer**, og klik på **Opret monitor**. Klik på **Flere monitortyper**, vælg **Protokoller**, og skriv et navn.
2. Vælg **En besked dukker op**, og lad **Beskeden indeholder** være tomt.
3. Åbn **Flere felter**. Tilføj attributten `winlog.event_id` under **Filtrér efter attributter**, vælg **matcher**, og indsæt linjen ovenfor. Tilføj `winlog.channel` på samme måde med `Directory Service OR DFS Replication`: DNS-serveren har sin egen `4012`. Tilføj `resource.host.name` under **Gruppér efter attributter**.
4. Behold **Mere end** `0` under **Hvornår der advares**, og sæt **Tidsvindue** til **Seneste 24 timer**.
5. Behold **Opret en advarsel** under **Hvad der sker**, og giv advarslen titlen `Active Directory replication fails on {{resource.host.name}}`.

Hver domænecontroller får sin egen advarsel, som løses, når den ikke har logget nogen af disse hændelser i et døgn. Hændelsens tekst siger, hvad der mislykkedes, og Microsoft forklarer, [hvordan du finder årsagen](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` og `4012` kommer fra DFS Replication, som kopierer gruppepolitikkerne.

### Slå sikkerhedsreglerne til

Klik på **Slå anbefalet til** under **Produkter → Sikkerhedshændelser → Oversigt**. OneUptime finder derefter sikkerhedshændelser i dine værters logfiler og fortæller dig, når nogen gætter adgangskoder. Resten finder du under **Detektioner → Regelbibliotek**: Søg efter `Windows`, og klik på **Tilføj** ved de regler, du vil have. Disse handler om domænet:

| Regel | Hvad den fortæller dig |
| --- | --- |
| **Password hashes of a Windows domain requested** | Nogen har bedt om en kopi af hver adgangskodes hash, som domænecontrollere gør indbyrdes (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Nogen samler billetter, som tjenestekontis adgangskoder kan knækkes ud fra (Kerberoasting) |
| **Group policy of a Windows domain changed** | Nogen har oprettet, ændret, slettet eller tilknyttet en gruppepolitik |
| **Windows account policy changed** | Nogen har ændret reglerne for adgangskoder eller for at låse konti |
| **Trust of a Windows domain changed** | Nogen har tilføjet, ændret eller fjernet et tillidsforhold til et andet domæne |
| **Windows auditing turned off** | Nogen har slået noget af det fra, som Windows registrerer |
| **Member added to a Windows administrators group** | Nogen er blevet administrator |
| **Windows account locked out** | En konto blev låst efter for mange forkerte adgangskoder |
| **Windows event log cleared** | Nogen har ryddet Security- eller System-loggen |

### Bestem, hvad Windows registrerer

Reglerne læser det, Windows skriver i Security-loggen på hver domænecontroller. Windows Server lader to af de indstillinger, de har brug for, være slået fra: ændringer i kataloget og mislykkede Kerberos-logins. Slå de fire til, som kun betyder noget på en domænecontroller, i PowerShell kørt som administrator:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Hvis en gruppepolitik bestemmer den avancerede overvågningspolitik på dine domænecontrollere, eller du vil have en til det, skal du i stedet angive det dér, under **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows registrerer derefter [kun det, som gruppepolitikker nævner](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), så nævn alt det, reglerne læser:

| Kategori | Indstillinger, og hvad hver af dem skal registrere |
| --- | --- |
| Account Logon | Kerberos Authentication Service: fejl. Kerberos Service Ticket Operations: succes |
| Account Management | Security Group Management: succes. User Account Management: succes og fejl |
| DS Access | Directory Service Access: succes. Directory Service Changes: succes |
| Logon/Logoff | Logoff: succes. Logon: succes og fejl |
| Policy Change | Authentication Policy Change: succes |

Security-loggen fyldes så hurtigere og overskriver sine ældste hændelser, når den er fuld: Giv den mere end de 20 MB, den starter med, hvis du kigger tilbage i den. Det meste af den bliver på domænecontrolleren. OneUptime tager ingen vellykkede netværks- eller tjenestelogins, kun de Kerberos-billetter, der kan knækkes, og ingen kopier af kataloget, som domænecontrollere eller Microsoft Entra Connect (`MSOL_…`) laver.
:::

## Tjek fra netværket

En domænecontroller kan se sund ud indefra, mens ingen kan nå den. Tilføj disse monitorer, tjekket af din brugerdefinerede sonde:

| Hvad der skal tjekkes | Monitor | Hvad du skriver |
| --- | --- | --- |
| Kataloget svarer | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` og port `389` med **Kræv et LDAP-svar** slået til. Port `3268` er det globale katalog, `88` er Kerberos |
| Dets certifikat til LDAP over TLS er gyldigt og udløber ikke snart | [SSL-certifikat](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Har du et certifikat fra dit eget nøglecenter, så [ændr kriterierne](/docs/monitor/ssl-certificate-monitor#fejlfinding) |
| Computere kan finde domænecontrollerne | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, posttypen `SRV` og en domænecontroller som DNS-server |
| Dens ur går rigtigt | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Standardkriterierne advarer ved ét sekund; Kerberos afviser logins ved fem minutter |

## Prøv det

| Gør dette | Hvad der sker |
| --- | --- |
| Stop Active Directory Web Services, som kun administrationsværktøjer bruger, på én domænecontroller i ti minutter: `Stop-Service ADWS`, derefter `Start-Service ADWS` | **Windows Service Stopped** åbner en advarsel efter cirka fem minutter og løser den, når tjenesten kører |
| Opret en tom gruppepolitik, og slet den igen | **Group policy of a Windows domain changed** åbner en sag |
| Log ind ti gange inden for fem minutter med en forkert adgangskode på én computer og som en testkonto | **Brute force from one IP address** åbner en sag |

## Fejlfinding

:::details Dashboardets tal fra kataloget forbliver tomme
Domænecontrolleren kører måske din egen collector-konfiguration, som kun læser det, den nævner: [Skift, hvad værter indsamler](/docs/telemetry/hosts#skift-hvad-værter-indsamler) siger, hvilke modtagere du skal kopiere fra OneUptimes standard. Kører den standarden, så se i [dens collectors log](/docs/telemetry/hosts#tjek-en-værts-collector), som ved hver start siger, hvilke logfiler og tællere den ikke fandt.
:::

:::details Den tomme gruppepolitik åbnede ingen sag
Se efter hændelserne for dens oprettelse (`5137`) og sletning (`5141`) på den domænecontroller, hvor du lavede ændringen:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Er der ingen, har gruppepolitikkernes beholder ingen overvågningspost. Slå **View → Advanced Features** til i **Active Directory Users and Computers**, og tilføj en til **System → Policies** for **Everyone**, **Success**, på **This object and all descendant objects**. Microsoft viser [hvert klik for hele domænet](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details En af vores tjenester kopierer kataloget, og hver kopi åbner en sag
En sikkerhedskopiering eller en synkronisering af adgangskoder kan have en god grund til at læse hashene. Åbn reglen **Password hashes of a Windows domain requested** under **Detektioner → Detektionsregler**, og udelad dens konto i **Sigma-regel (YAML)**:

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

## Næste trin

:::cards
- [Sikkerhedshændelser](/docs/telemetry/security-events): Søg i det, dine domænecontrollere har registreret, og skriv dine egne regler.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importér logins og ændringer fra skysiden af dit katalog.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importér dens advarsler, også dem fra Defender for Identity på dine domænecontrollere.
- [Værter](/docs/telemetry/hosts): Skift, hvad dine værter indsamler, og hold øje med deres collectorer.
:::
