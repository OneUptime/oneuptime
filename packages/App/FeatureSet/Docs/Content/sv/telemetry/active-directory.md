# Active Directory

Få veta när en domänkontrollant eller någon av dess tjänster stannar, när domänkontrollanter inte längre kopierar katalogen till varandra och när någon försöker ta över domänen. Dina domänkontrollanter kör samma insamlare som dina andra Windows-värdar. OneUptimes standardkonfiguration läser det som bara en domänkontrollant har, så det finns ingen konfiguration att skriva.

:::cards
- [Vad OneUptime berättar för dig](#vad-oneuptime-berättar-för-dig): Varje fel i en domän och larmet, monitorn eller regeln som talar om det.
- [Konfigurera](#konfigurera): Sex steg, insamlaren först.
- [Kontrollera från nätverket](#kontrollera-från-nätverket): Katalogens port, certifikat, DNS-poster och klocka.
- [Prova](#prova): Tre små test som visar att det fungerar i din domän.
:::

## Vad OneUptime berättar för dig

| Vad som går fel | Vad som talar om det |
| --- | --- |
| En domänkontrollant går ner eller dess disk blir full | Larmen **Host Stopped Reporting** och **High Filesystem Usage** |
| En av dess tjänster stannar, till exempel Active Directory Domain Services, Kerberos, DNS eller Netlogon | Larmet **Windows Service Stopped** |
| Domänkontrollanter kopierar inte längre katalogen eller dess grupprinciper till varandra | [Ett larm om felen de loggar](#larma-om-misslyckad-replikering) |
| Katalogen tar inte emot anslutningar, dess certifikat går ut, dess DNS-poster är borta eller dess klocka går fel | [Monitorer som kontrollerar från nätverket](#kontrollera-från-nätverket) |
| Någon gissar lösenord, kopierar lösenordens hashar eller ändrar en administratörsgrupp, en grupprincip eller ett förtroende | [Säkerhetsregler](#slå-på-säkerhetsreglerna) |

> [!NOTE]
> OneUptime läser en domänkontrollants händelser och räknare så som Microsoft dokumenterar dem. [Prova det](#prova) i din egen domän innan du litar på det.

## Innan du börjar

- Domänkontrollanter med Windows Server 2019 eller senare, administratörsrättigheter på var och en och utgående HTTPS från dem till din OneUptime-URL.
- Rätt att redigera grupprincipen för dina domänkontrollanter, om en styr [vad Windows registrerar](#ange-vad-windows-registrerar).
- En [anpassad sond](/docs/probe/custom-probe) i samma nätverk, för [kontrollerna från nätverket](#kontrollera-från-nätverket).

## Konfigurera

:::steps
### Lägg till dina domänkontrollanter

Öppna **Produkter → Infrastruktur → Värdar**, välj **Lägg till värd** och sedan **Windows**. Kör kommandot som visas på varje domänkontrollant, i PowerShell som körs som administratör. [Lägg till en värd](/docs/telemetry/hosts#lägg-till-en-värd) förklarar dess alternativ.

Varje domänkontrollant visas under **Värdar**. Utöver det som varje Windows-värd skickar skickar den fel och varningar ur sina händelseloggar Directory Service, DFS Replication och DNS Server och fem siffror om katalogen: LDAP-sessioner, bindningar och sökningar per sekund, hur lång tid den senaste lyckade bindningen tog och de replikeringsåtgärder som väntar.

### Öppna instrumentpanelen

Öppna **Produkter → Instrumentpaneler**, klicka på **Skapa instrumentpanel** och välj **Active Directory Dashboard**. Den visar dina domänkontrollanter sida vid sida: de här siffrorna, om katalogens tjänster körs, felen de loggar och vem som har ändrat konton, grupper och principer.

### Slå på larmen

Öppna en av domänkontrollanterna under **Värdar** och sedan dess **Rekommendationer**. Välj **Flottövergripande (Alla värdar)**, markera **Host Stopped Reporting**, **High Filesystem Usage** och **Windows Service Stopped** och skapa dem. Vart och ett är en enda monitor för alla dina värdar, även dem du lägger till senare.

**Windows Service Stopped** övervakar de tjänster som startar med Windows. Kör det här på en domänkontrollant för att se vilka av katalogens tjänster som gör det:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Larma om misslyckad replikering

En domänkontrollant som inte kan kopiera från de andra skriver det i sina händelseloggar, med någon av de här händelserna:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Larma om dem med en [loggmonitor](/docs/monitor/logs-monitor):

1. Gå till **Monitorer** och klicka på **Skapa monitor**. Klicka på **Fler monitortyper**, välj **Loggar** och ange ett namn.
2. Välj **Ett meddelande dyker upp** och lämna **Meddelandet innehåller** tomt.
3. Öppna **Fler fält**. Lägg till attributet `winlog.event_id` under **Filtrera efter attribut**, välj **matchar** och klistra in raden ovan. Lägg till `winlog.channel` på samma sätt, med `Directory Service OR DFS Replication`: DNS-servern har en egen `4012`. Lägg till `resource.host.name` under **Gruppera efter attribut**.
4. Behåll **Fler än** `0` under **När det ska larmas** och sätt **Tidsfönster** till **Senaste 24 timmarna**.
5. Behåll **Skapa ett larm** under **Vad som händer** och ge larmet titeln `Active Directory replication fails on {{resource.host.name}}`.

Varje domänkontrollant får ett eget larm, som löses när den inte har loggat någon av de här händelserna på ett dygn. Händelsens text säger vad som misslyckades, och Microsoft förklarar [hur du hittar orsaken](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` och `4012` kommer från DFS Replication, som kopierar grupprinciperna.

### Slå på säkerhetsreglerna

Klicka på **Slå på rekommenderat** under **Produkter → Säkerhetshändelser → Översikt**. OneUptime hittar sedan säkerhetshändelser i dina värdars loggar och säger till när någon gissar lösenord. Resten finns under **Detektioner → Regelbibliotek**: Sök efter `Windows` och klicka på **Lägg till** vid de regler du vill ha. De här handlar om domänen:

| Regel | Vad den berättar för dig |
| --- | --- |
| **Password hashes of a Windows domain requested** | Någon bad om en kopia av varje lösenords hash, så som domänkontrollanter gör sinsemellan (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Någon samlar biljetter som tjänstkontons lösenord kan knäckas ur (Kerberoasting) |
| **Group policy of a Windows domain changed** | Någon skapade, ändrade, tog bort eller länkade en grupprincip |
| **Windows account policy changed** | Någon ändrade reglerna för lösenord eller för låsning av konton |
| **Trust of a Windows domain changed** | Någon lade till, ändrade eller tog bort ett förtroende med en annan domän |
| **Windows auditing turned off** | Någon stängde av en del av det som Windows registrerar |
| **Member added to a Windows administrators group** | Någon blev administratör |
| **Windows account locked out** | Ett konto låstes efter för många felaktiga lösenord |
| **Windows event log cleared** | Någon rensade Security- eller System-loggen |

### Ange vad Windows registrerar

Reglerna läser det som Windows skriver i Security-loggen på varje domänkontrollant. Windows Server lämnar två av inställningarna de behöver avstängda: ändringar i katalogen och misslyckade Kerberos-inloggningar. Slå på de fyra som bara har betydelse på en domänkontrollant, i PowerShell som körs som administratör:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Om en grupprincip styr den avancerade granskningsprincipen på dina domänkontrollanter, eller om du vill att en ska göra det, anger du det där i stället, under **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows registrerar sedan [bara det som grupprinciper nämner](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), så nämn allt som reglerna läser:

| Kategori | Inställningar, och vad var och en ska registrera |
| --- | --- |
| Account Logon | Kerberos Authentication Service: misslyckade. Kerberos Service Ticket Operations: lyckade |
| Account Management | Security Group Management: lyckade. User Account Management: lyckade och misslyckade |
| DS Access | Directory Service Access: lyckade. Directory Service Changes: lyckade |
| Logon/Logoff | Logoff: lyckade. Logon: lyckade och misslyckade |
| Policy Change | Authentication Policy Change: lyckade |

Security-loggen fylls då snabbare och skriver över sina äldsta händelser när den är full: Ge den mer än de 20 MB den börjar med om du ser tillbaka i den. Det mesta av den stannar på domänkontrollanten. OneUptime tar inga lyckade nätverks- eller tjänstinloggningar, av Kerberos-biljetterna bara dem som kan knäckas och inga kopior av katalogen som domänkontrollanter eller Microsoft Entra Connect (`MSOL_…`) gör.
:::

## Kontrollera från nätverket

En domänkontrollant kan se frisk ut inifrån medan ingen når den. Lägg till de här monitorerna, kontrollerade av din anpassade sond:

| Vad som ska kontrolleras | Monitor | Vad du anger |
| --- | --- | --- |
| Katalogen svarar | [Port](/docs/monitor/port-monitor) | `dc01.corp.example.com` och port `389`, med **Kräv ett LDAP-svar** påslaget. Port `3268` är den globala katalogen, `88` är Kerberos |
| Dess certifikat för LDAP över TLS är giltigt och går inte snart ut | [SSL-certifikat](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. För ett certifikat från din egen certifikatutfärdare [ändrar du kriterierna](/docs/monitor/ssl-certificate-monitor#felsökning) |
| Datorer hittar domänkontrollanterna | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, posttypen `SRV` och en domänkontrollant som DNS-server |
| Dess klocka går rätt | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. Standardkriterierna larmar vid en sekund; Kerberos nekar inloggningar vid fem minuter |

## Prova

| Gör så här | Vad som följer |
| --- | --- |
| Stoppa Active Directory Web Services, som bara administrationsverktyg använder, på en domänkontrollant i tio minuter: `Stop-Service ADWS`, sedan `Start-Service ADWS` | **Windows Service Stopped** öppnar ett larm efter ungefär fem minuter och löser det när tjänsten körs |
| Skapa en tom grupprincip och ta bort den igen | **Group policy of a Windows domain changed** öppnar ett ärende |
| Logga in tio gånger inom fem minuter med fel lösenord, på en dator och som ett testkonto | **Brute force from one IP address** öppnar ett ärende |

## Felsökning

:::details Instrumentpanelens siffror om katalogen förblir tomma
Domänkontrollanten kör kanske en egen insamlarkonfiguration, som bara läser det den nämner: [Ändra vad värdar samlar in](/docs/telemetry/hosts#ändra-vad-värdar-samlar-in) säger vilka mottagare du ska kopiera från OneUptimes standard. Kör den standarden tittar du i [insamlarens logg](/docs/telemetry/hosts#kontrollera-en-värds-insamlare), som vid varje start säger vilka loggar och räknare den inte hittade.
:::

:::details Den tomma grupprincipen öppnade inget ärende
Leta efter händelserna för att den skapades (`5137`) och togs bort (`5141`), på domänkontrollanten där du gjorde ändringen:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Finns det inga har grupprincipernas behållare ingen granskningspost. Slå på **View → Advanced Features** i **Active Directory Users and Computers** och lägg till en på **System → Policies** för **Everyone**, **Success**, på **This object and all descendant objects**. Microsoft visar [varje klick för hela domänen](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing).
:::

:::details En av våra tjänster kopierar katalogen, och varje kopia öppnar ett ärende
En säkerhetskopiering eller en lösenordssynkronisering kan ha goda skäl att läsa hasharna. Öppna regeln **Password hashes of a Windows domain requested** under **Detektioner → Detektionsregler** och undanta dess konto i **Sigma-regel (YAML)**:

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

## Nästa steg

:::cards
- [Säkerhetshändelser](/docs/telemetry/security-events): Sök i det dina domänkontrollanter har registrerat och skriv egna regler.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importera inloggningarna och ändringarna från molnsidan av din katalog.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importera dess larm, även dem från Defender for Identity på dina domänkontrollanter.
- [Värdar](/docs/telemetry/hosts): Ändra vad dina värdar samlar in och håll koll på deras insamlare.
:::
