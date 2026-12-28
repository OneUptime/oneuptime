# Active Directory

Weet wanneer een domeincontroller of een van zijn services stopt, wanneer domeincontrollers de directory niet meer naar elkaar kopiëren en wanneer iemand het domein probeert over te nemen. Op je domeincontrollers draait dezelfde collector als op je andere Windows-hosts. De standaardconfiguratie van OneUptime leest wat alleen een domeincontroller heeft, dus je hoeft geen configuratie te schrijven.

:::cards
- [Wat OneUptime je vertelt](#wat-oneuptime-je-vertelt): Elke storing van een domein, en de waarschuwing, monitor of regel die hem meldt.
- [Instellen](#instellen): Zes stappen, eerst de collector.
- [Controleren vanaf het netwerk](#controleren-vanaf-het-netwerk): De poort, het certificaat, de DNS-records en de klok van de directory.
- [Uitproberen](#uitproberen): Drie kleine tests die laten zien dat het in jouw domein werkt.
:::

## Wat OneUptime je vertelt

| Wat er misgaat | Wat het je vertelt |
| --- | --- |
| Een domeincontroller valt uit, of zijn schijf loopt vol | De waarschuwingen **Host Stopped Reporting** en **High Filesystem Usage** |
| Een van zijn services stopt, zoals Active Directory Domain Services, Kerberos, DNS of Netlogon | De waarschuwing **Windows Service Stopped** |
| Domeincontrollers kopiëren de directory of haar groepsbeleid niet meer naar elkaar | [Een waarschuwing over de fouten die ze loggen](#laat-je-waarschuwen-bij-mislukte-replicatie) |
| De directory neemt geen verbindingen aan, haar certificaat verloopt, haar DNS-records zijn weg of haar klok loopt verkeerd | [Monitoren die vanaf het netwerk controleren](#controleren-vanaf-het-netwerk) |
| Iemand raadt wachtwoorden, kopieert de wachtwoordhashes of wijzigt een beheerdersgroep, een groepsbeleid of een vertrouwensrelatie | [Beveiligingsregels](#zet-de-beveiligingsregels-aan) |

> [!NOTE]
> OneUptime leest de gebeurtenissen en tellers van een domeincontroller zoals Microsoft ze documenteert. [Probeer het uit](#uitproberen) in je eigen domein voordat je erop vertrouwt.

## Voordat je begint

- Domeincontrollers met Windows Server 2019 of nieuwer, beheerdersrechten op elk ervan en uitgaand HTTPS vanaf de domeincontrollers naar je OneUptime-URL.
- Het recht om het groepsbeleid van je domeincontrollers te bewerken, als een groepsbeleid bepaalt [wat Windows vastlegt](#stel-in-wat-windows-vastlegt).
- Een [aangepaste sonde](/docs/probe/custom-probe) in hetzelfde netwerk, voor de [controles vanaf het netwerk](#controleren-vanaf-het-netwerk).

## Instellen

:::steps
### Voeg je domeincontrollers toe

Open **Producten → Infrastructuur → Hosts**, selecteer **Host toevoegen** en kies **Windows**. Voer de opdracht die je ziet uit op elke domeincontroller, in PowerShell als administrator. [Een host toevoegen](/docs/telemetry/hosts#een-host-toevoegen) legt de opties uit.

Elke domeincontroller verschijnt onder **Hosts**. Naast wat elke Windows-host stuurt, stuurt hij de fouten en waarschuwingen uit zijn gebeurtenislogboeken Directory Service, DFS Replication en DNS Server en vijf cijfers van de directory: LDAP-sessies, binds en zoekopdrachten per seconde, hoelang de laatste geslaagde bind duurde en de replicatiebewerkingen die wachten.

### Open het dashboard

Open **Producten → Dashboards**, klik op **Dashboard aanmaken** en kies **Active Directory Dashboard**. Het toont je domeincontrollers naast elkaar: deze cijfers, of de services van de directory draaien, de fouten die ze loggen en wie accounts, groepen en beleid heeft gewijzigd.

### Zet de waarschuwingen aan

Open een van de domeincontrollers onder **Hosts** en daarna **Aanbevelingen**. Kies **Vlootbreed (Alle hosts)**, selecteer **Host Stopped Reporting**, **High Filesystem Usage** en **Windows Service Stopped** en maak ze aan. Elk ervan is één monitor voor al je hosts, ook voor de hosts die je later toevoegt.

**Windows Service Stopped** bewaakt de services die met Windows starten. Voer dit uit op een domeincontroller om te zien welke services van de directory dat zijn:

```powershell
Get-Service NTDS, Kdc, DNS, DFSR, Netlogon, W32Time, ADWS | Format-Table Name, StartType, Status
```

### Laat je waarschuwen bij mislukte replicatie

Een domeincontroller die niet van de andere kan kopiëren, meldt dat in zijn gebeurtenislogboeken met een van deze gebeurtenissen:

```text
1311 OR 1388 OR 1864 OR 1925 OR 1988 OR 2042 OR 2087 OR 2088 OR 2213 OR 4012
```

Laat je erover waarschuwen met een [logmonitor](/docs/monitor/logs-monitor):

1. Ga naar **Monitoren** en klik op **Monitor maken**. Klik op **Meer monitortypen**, kies **Logboeken** en voer een naam in.
2. Kies **Er verschijnt een bericht** en laat **Bericht bevat** leeg.
3. Open **Meer velden**. Voeg bij **Filteren op attributen** het attribuut `winlog.event_id` toe, kies **komt overeen met** en plak de regel hierboven. Voeg `winlog.channel` op dezelfde manier toe, met `Directory Service OR DFS Replication`: de DNS-server heeft een eigen `4012`. Voeg bij **Groeperen op attributen** `resource.host.name` toe.
4. Laat bij **Wanneer waarschuwen** **Meer dan** `0` staan en zet **Tijdvenster** op **Laatste 24 uur**.
5. Laat bij **Wat er gebeurt** **Een waarschuwing maken** staan en geef de waarschuwing de titel `Active Directory replication fails on {{resource.host.name}}`.

Elke domeincontroller krijgt een eigen waarschuwing, die wordt opgelost zodra hij een dag lang geen van deze gebeurtenissen heeft gelogd. De tekst van de gebeurtenis zegt wat er mislukt is, en Microsoft legt uit [hoe je de oorzaak vindt](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/troubleshoot/troubleshooting-active-directory-replication-problems). `2213` en `4012` komen van DFS Replication, dat het groepsbeleid kopieert.

### Zet de beveiligingsregels aan

Klik onder **Producten → Beveiligingsgebeurtenissen → Overzicht** op **Aanbevolen inschakelen**. OneUptime vindt dan beveiligingsgebeurtenissen in de logboeken van je hosts en vertelt je wanneer iemand wachtwoorden raadt. Open voor de rest **Detecties → Regelbibliotheek**, zoek naar `Windows` en klik op **Toevoegen** bij de regels die je wilt. Deze gaan over het domein:

| Regel | Wat hij je vertelt |
| --- | --- |
| **Password hashes of a Windows domain requested** | Iemand vroeg om een kopie van elke wachtwoordhash, zoals domeincontrollers onderling doen (DCSync) |
| **Crackable Kerberos tickets requested for many services** | Iemand verzamelt tickets waaruit de wachtwoorden van serviceaccounts te kraken zijn (Kerberoasting) |
| **Group policy of a Windows domain changed** | Iemand heeft een groepsbeleid gemaakt, gewijzigd, verwijderd of gekoppeld |
| **Windows account policy changed** | Iemand heeft de regels voor wachtwoorden of voor het vergrendelen van accounts gewijzigd |
| **Trust of a Windows domain changed** | Iemand heeft een vertrouwensrelatie met een ander domein toegevoegd, gewijzigd of verwijderd |
| **Windows auditing turned off** | Iemand heeft een deel uitgezet van wat Windows vastlegt |
| **Member added to a Windows administrators group** | Iemand is beheerder geworden |
| **Windows account locked out** | Een account is vergrendeld na te veel verkeerde wachtwoorden |
| **Windows event log cleared** | Iemand heeft het Security- of System-logboek gewist |

### Stel in wat Windows vastlegt

De regels lezen wat Windows in het Security-logboek van elke domeincontroller schrijft. Windows Server laat twee van de instellingen die ze nodig hebben uit staan: wijzigingen in de directory en mislukte Kerberos-aanmeldingen. Zet de vier instellingen aan die alleen op een domeincontroller tellen, in PowerShell als administrator:

```powershell
auditpol /set /subcategory:"{0CCE923B-69AE-11D9-BED3-505054503030}","{0CCE923C-69AE-11D9-BED3-505054503030}","{0CCE9240-69AE-11D9-BED3-505054503030}" /success:enable
auditpol /set /subcategory:"{0CCE9242-69AE-11D9-BED3-505054503030}" /failure:enable
```

Als een groepsbeleid het geavanceerde controlebeleid van je domeincontrollers bepaalt, of als je dat wilt, stel het dan daar in, onder **Computer Configuration → Policies → Windows Settings → Security Settings → Advanced Audit Policy Configuration**. Windows legt daarna [alleen vast wat groepsbeleid noemt](https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-10/security/threat-protection/auditing/advanced-security-auditing-faq), dus noem alles wat de regels lezen:

| Categorie | Instellingen, en wat elke instelling moet vastleggen |
| --- | --- |
| Account Logon | Kerberos Authentication Service: mislukt. Kerberos Service Ticket Operations: geslaagd |
| Account Management | Security Group Management: geslaagd. User Account Management: geslaagd en mislukt |
| DS Access | Directory Service Access: geslaagd. Directory Service Changes: geslaagd |
| Logon/Logoff | Logoff: geslaagd. Logon: geslaagd en mislukt |
| Policy Change | Authentication Policy Change: geslaagd |

Het Security-logboek raakt dan sneller vol en overschrijft daarna zijn oudste gebeurtenissen: geef het meer dan de 20 MB waarmee het begint als je erin terugkijkt. Het meeste ervan blijft op de domeincontroller. OneUptime neemt geen geslaagde netwerk- of serviceaanmeldingen over, van de Kerberos-tickets alleen die te kraken zijn, en geen kopieën van de directory die domeincontrollers of Microsoft Entra Connect (`MSOL_…`) maken.
:::

## Controleren vanaf het netwerk

Een domeincontroller kan er van binnen gezond uitzien terwijl niemand hem bereikt. Voeg deze monitoren toe en laat je aangepaste sonde ze controleren:

| Wat te controleren | Monitor | Wat je invoert |
| --- | --- | --- |
| De directory antwoordt | [Poort](/docs/monitor/port-monitor) | `dc01.corp.example.com` en poort `389`, met **Een LDAP-antwoord vereisen** ingeschakeld. Poort `3268` is de globale catalogus, `88` is Kerberos |
| Haar certificaat voor LDAP over TLS is geldig en verloopt niet binnenkort | [SSL-certificaat](/docs/monitor/ssl-certificate-monitor) | `https://dc01.corp.example.com:636`. Voor een certificaat van je eigen certificeringsinstantie [wijzig je de criteria](/docs/monitor/ssl-certificate-monitor#problemen-oplossen) |
| Computers vinden de domeincontrollers | [DNS](/docs/monitor/dns-monitor) | `_ldap._tcp.dc._msdcs.corp.example.com`, het recordtype `SRV` en een domeincontroller als DNS-server |
| Zijn klok loopt goed | [NTP](/docs/monitor/ntp-monitor) | `dc01.corp.example.com`. De standaardcriteria waarschuwen bij één seconde; Kerberos weigert aanmeldingen bij vijf minuten |

## Uitproberen

| Doe dit | Wat er volgt |
| --- | --- |
| Stop Active Directory Web Services, dat alleen beheerprogramma's gebruiken, tien minuten op één domeincontroller: `Stop-Service ADWS`, daarna `Start-Service ADWS` | **Windows Service Stopped** opent na ongeveer vijf minuten een waarschuwing en lost die op zodra de service draait |
| Maak een leeg groepsbeleid en verwijder het weer | **Group policy of a Windows domain changed** opent een zaak |
| Meld je binnen vijf minuten tien keer aan met een verkeerd wachtwoord, op één computer en met een testaccount | **Brute force from one IP address** opent een zaak |

## Problemen oplossen

:::details De cijfers van de directory blijven leeg op het dashboard
Op de domeincontroller draait misschien een eigen collectorconfiguratie, die alleen leest wat ze noemt: [Wijzigen wat hosts verzamelen](/docs/telemetry/hosts#wijzigen-wat-hosts-verzamelen) vertelt welke receivers je uit de standaard van OneUptime kopieert. Draait daar de standaard, kijk dan in [het logboek van de collector](/docs/telemetry/hosts#de-collector-van-een-host-controleren). Dat vertelt bij elke start welke logboeken en tellers hij niet vond.
:::

:::details Het lege groepsbeleid opende geen zaak
Zoek de gebeurtenissen van het maken (`5137`) en het verwijderen (`5141`) op de domeincontroller waarop je de wijziging hebt gedaan:

```powershell
Get-WinEvent -FilterHashtable @{ LogName = 'Security'; Id = 5137, 5141 } -MaxEvents 5 | Format-List TimeCreated, Message
```

Zijn die er niet, dan heeft de container van het groepsbeleid geen controlevermelding. Zet in **Active Directory Users and Computers** **View → Advanced Features** aan en voeg er een toe aan **System → Policies**, voor **Everyone**, **Success**, op **This object and all descendant objects**. Microsoft laat [elke klik voor het hele domein](https://learn.microsoft.com/en-us/defender-for-identity/deploy/configure-windows-event-collection#configure-domain-object-auditing) zien.
:::

:::details Een service van ons kopieert de directory, en elke kopie opent een zaak
Een back-up of een wachtwoordsynchronisatie kan een goede reden hebben om de hashes te lezen. Open de regel **Password hashes of a Windows domain requested** onder **Detecties → Detectieregels** en sluit het account ervan uit in **Sigma-regel (YAML)**:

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

## Volgende stappen

:::cards
- [Beveiligingsgebeurtenissen](/docs/telemetry/security-events): Doorzoek wat je domeincontrollers hebben vastgelegd en schrijf je eigen regels.
- [Microsoft Entra ID](/docs/integrations/microsoft-entra-id): Importeer de aanmeldingen en wijzigingen van de cloudkant van je directory.
- [Microsoft Defender XDR](/docs/integrations/microsoft-defender-xdr): Importeer de waarschuwingen ervan, ook die van Defender for Identity op je domeincontrollers.
- [Hosts](/docs/telemetry/hosts): Wijzig wat je hosts verzamelen en houd hun collectors in de gaten.
:::
