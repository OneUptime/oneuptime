# Netwerkapparaat-monitor

Monitor switches, routers, firewalls, access points, PDU's, camera's en printers: alles met een adres op je netwerk, of het nu SNMP spreekt of niet.

Voeg een apparaat toe met zijn adres en een sonde, en de sonde pingt het volgens een schema: het apparaat krijgt een status bereikbaar of onbereikbaar, een plek op de netwerkkaart en een stem in de gezondheid van zijn locatie. Geef het SNMP-inloggegevens en dezelfde sonde voert er ook een SNMP-walk op uit: interfaces en de optics daarin, hardware-inventaris, LLDP- en CDP-buren en gezondheids-OID's. Voeg een monitor toe, of een waarschuwingsbeleid voor een hele vloot, en de polls en traps ervan openen incidenten en waarschuwingen.

:::cards
- [Een apparaat toevoegen](#een-netwerkapparaat-toevoegen): Het adres en een sonde, op één pagina.
- [Een netwerk ontdekken](#apparaten-ontdekken-met-een-netwerkscan): Scan een adresbereik en importeer wat antwoordt.
- [Apparaten via SNMP uitlezen](#snmp-inloggegevens-en-inloggegevensprofielen): Interfaces, optics, inventaris en gezondheid.
- [Gewaarschuwd worden](#waarschuwingen): Een monitor voor één apparaat, een beleid voor een vloot.
- [De kaart bekijken](#netwerktopologie): Buren live getekend, geëxporteerd als pdf.
- [Een probleem oplossen](#problemen-oplossen): Apparaten in behandeling, mislukte walks, traps die niet aankomen.
:::

## Hoe het werkt

```mermaid title="Hoe een netwerkapparaat bewaakt wordt"
flowchart TB
    Probe["Sonde in het netwerk<br/>van het apparaat"]
    Device["Netwerkapparaat"]
    Data["Status, metrieken,<br/>interfaces, kaart"]
    Monitor["Netwerkapparaat-<br/>monitor"]
    Policy["Waarschuwingsbeleid"]
    Incident["Incident of waarschuwing"]
    Probe -->|"Ping,<br/>elke poll"| Device
    Probe -->|"SNMP-walk, met<br/>inloggegevens"| Device
    Device -->|"SNMP-traps"| Probe
    Device --> Data
    Data --> Monitor
    Policy --->|"Richt in"| Monitor
    Monitor -->|"Criterium vervuld"| Incident
```

Het apparaat en de monitor doen verschillend werk:

| Onderdeel | Wat het doet | Wanneer je het nodig hebt |
| --- | --- | --- |
| Het apparaat | De sonde pollt het volgens het eigen schema van het apparaat. Elke poll legt bereikbaarheid, ping-rondetijd en pakketverlies vast; een poll met SNMP-inloggegevens leest ook de identiteit, interfaces, buren en gezondheids-OID's van het apparaat. | Altijd: het apparaat is wat je toevoegt. |
| Een monitor | Beoordeelt criteria tegen elk pollresultaat en elke trap van het apparaat, en opent incidenten en waarschuwingen. | Alleen voor incidenten en waarschuwingen. Status, inventaris, grafieken en de kaart hebben geen monitor nodig. |

## Voordat je begint

- **Een sonde die het apparaat kan bereiken.** De sonde pingt en walkt het apparaat vanuit haar eigen netwerk, dus een apparaat op een privéadres heeft een [eigen sonde](/docs/probe/custom-probe) binnen dat netwerk nodig: een sonde op het openbare internet kan het niet bereiken.
- **SNMP, voor meer dan ping.** Optioneel. Een v1- of v2c-community string, of een SNMPv3-gebruiker, ingesteld op het apparaat, met UDP 161 open vanaf de sonde. Zonder dat wordt het apparaat alleen gepingd.
- **Traps, syslog en flows.** Optioneel. De sonde ontvangt SNMP-traps op UDP 162, syslog op UDP en TCP 5140, en flowrecords op UDP 2055, 4739 en 6343, dus open die vanaf je apparaten naar de sonde.

## Het netwerkoverzicht

**Netwerk → Overzicht** is waar het Netwerk-gedeelte opent, en het begint met het antwoord: één zin die zegt of je netwerk gezond is en, als dat niet zo is, wat er mis is, het slechtste nieuws eerst.

| Wat er staat | Wanneer |
| --- | --- |
| **3 apparaten zijn onbereikbaar** | De sonde of de monitor van een apparaat kan het niet bereiken. |
| **2 locaties hebben aandacht nodig** | Elk apparaat antwoordt, maar de gezondheid van een locatie is niet operationeel. |
| **5 interfaces zijn uitgevallen** | Elk apparaat antwoordt, maar er zijn poorten uitgevallen. |
| **2 apparaten melden hun details niet** | Ze antwoorden op ping, maar hun SNMP-walk mislukt, dus hun interfaces en gezondheid worden niet ververst: meestal de inloggegevens. |
| **Wachten op de eerste controle** | Er zijn apparaten toegevoegd en hun sonde heeft ze nog niet gecontroleerd. |
| **Alle 40 apparaten zijn bereikbaar** | Elk apparaat antwoordt. Apparaten die nog op hun eerste controle wachten, worden op een eigen regel geteld. |

Daaronder zegt één regel of er iets een incident opent als een apparaat uitvalt: hoeveel [waarschuwingsbeleidsregels](#waarschuwingsbeleid) aan staan, of een link **Waarschuwingen instellen** als er geen is. De knoppen **Apparaat toevoegen** en **Discover Devices** ernaast openen die formulieren, en de tegels en lijsten eronder geven de details: apparaten en locaties die aandacht nodig hebben, de vloot per leverancier en recente scans.

Zolang er nog niets is toegevoegd, leidt het overzicht je in plaats daarvan door drie stappen. **Zet een sonde in je netwerk**: een sonde pingt en leest je apparaten uit vanuit hun eigen netwerk, dus **Een sonde toevoegen** geeft er een een naam, toont de opdracht die hem start en kijkt toe hoe hij verbinding maakt. **Voeg je apparaten toe**: **Apparaten ontdekken** scant een adresbereik zodat je kunt kiezen wat je toevoegt, het beste voor een heel netwerk of een nieuwe locatie, en **Eén apparaat toevoegen** voegt er één toe op IP-adres of hostnaam. **Krijg een melding als een apparaat uitvalt**: **Waarschuwingen instellen** opent de [waarschuwingsbeleidsregels](#waarschuwingsbeleid), waar het aanbevolen beleid één klik is. Op OneUptime Cloud vraagt [een sonde toevoegen](/docs/probe/custom-probe) het Growth-abonnement: daaronder zegt de stap dat en verwijst hij in plaats daarvan naar je factureringsinstellingen, en de eigen sondes van OneUptime op internet kunnen nog steeds apparaten met een openbaar adres controleren.

Het menu Netwerk houdt in beeld wat je elke dag opent: **Overzicht**, **Apparaten**, **Locaties**, **Kaart**, **Verkeer**, **Gebeurtenissen** en **Detectie**. De rest is ingeklapt in secties, en een sectie klapt vanzelf open op elk van haar pagina's:

| Sectie | Pagina's |
| --- | --- |
| **Topologie** | **Apparaattopologie**, **Gedetecteerde apparaten**, **Latentiematrix**, **Locatiekoppelingen**, **Apparaatkoppelingen** |
| **Regels** | **Regels voor automatisch importeren**, **Regels voor locatietoewijzing**, **Naamgevingsregels**, **Eigenaarsregels**, **Labelregels**, **Koppelingsregels**, **Auditlogboeken** |
| **Instellingen** | **Waarschuwingsbeleid**, **SNMP-inloggegevens**, **Apparaatrollen**, **Locatietypen**, **Adresnamen**, **Sjablonen voor OID-verzameling** |
| **Geavanceerd** | **SNMP-walk**, **Gearchiveerde apparaten** |

## Een netwerkapparaat toevoegen

:::steps
### De lijst met apparaten openen
Ga naar **Netwerk → Apparaten** en klik op **Apparaat toevoegen**. **Apparaat toevoegen** op het Netwerk-**Overzicht** opent hetzelfde formulier.

### Het adres van het apparaat typen
Typ bij **Hostnaam** het IP-adres of de hostnaam. Laat **Naam** leeg om het apparaat naar zijn hostnaam te noemen.

### De locatie en de sonde controleren
Kies de **Locatie** waar het apparaat staat, als je locaties gebruikt. **Sonde** vult zichzelf in met de standaardsonde van de locatie, of met de enige eigen sonde van het project; controleer dat het een sonde is die het apparaat kan bereiken.

### Het apparaat toevoegen
Klik op **Apparaat toevoegen**. Binnen een paar minuten pingt de sonde het apparaat en wordt de status **Online** of **Offline**. Met SNMP-inloggegevens vult ook het overzicht van het apparaat zich met de identiteit, interfaces en gezondheid na de eerste geslaagde walk.
:::

Het formulier is één pagina — de hostnaam, een naam, de locatie en de sonde — met **SNMP** en **Meer velden** eronder ingeklapt. Het vraagt niets over hoe het apparaat gemonitord wordt: elk apparaat dat je toevoegt wordt door zijn sonde gepolld, en de [override met gekoppelde monitor](#de-override-met-gekoppelde-monitor) staat op de pagina **Instellingen** van het apparaat voor de paar apparaten die hem nodig hebben.

De gegevens van een apparaat — naam, beschrijving, rol, locatie, labels en adressen — bewerk je daarna op één plek: de kaart **Device Settings** op de pagina **Instellingen**. De kaart **Apparaatgegevens** op het overzicht toont ze, met een link **Bewerken in Instellingen**.

### Het apparaat

| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| Hostnaam | Het IP-adres of de hostnaam die de sonde pingt, en via SNMP walkt zodra het apparaat inloggegevens heeft. | Ja |
| Naam | Een herkenbare naam, zoals core-switch-01. Laat het leeg en het apparaat krijgt de naam van zijn hostnaam. De API doet hetzelfde: een apparaat dat zonder naam wordt aangemaakt, krijgt de naam van zijn hostnaam. | Nee |
| Site | De [netwerklocatie](/docs/monitor/network-sites) waar het apparaat staat. De gezondheid van de locatie wordt samengevat uit haar apparaten en monitors, en een locatie met een standaardsonde vult de sonde hieronder in. | Nee |
| Sonde | De sonde die dit apparaat pingt, het via SNMP walkt als het inloggegevens heeft, en zijn traps, syslog en [flowrecords](/docs/monitor/network-traffic) ontvangt. Ze moet het apparaat rechtstreeks bereiken: een sonde op het openbare internet kan geen privéadres bereiken. | Ja |

**Sonde** vult zichzelf in waar dat kan: een project met precies één eigen sonde begint met die sonde, en het kiezen van een locatie vervangt haar door de [standaardsonde van de locatie](/docs/monitor/network-sites#monitoringstandaarden). Een sonde die je zelf hebt gekozen, wordt nooit overschreven. Stel een standaardsonde in op je locaties en een apparaat kan met alleen zijn adres worden toegevoegd. Een project zonder eigen sonde ziet dat onder het veld: **Een sonde toevoegen** ernaast opent het dialoogvenster van het overzicht in een nieuw tabblad, zodat het formulier blijft zoals je het achterliet, en de eigen sondes van het project staan bovenaan de lijst, onder **Je sondes**.

### Meer velden (ingeklapt)

| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| Beschrijving | Vrije tekst. | Nee |
| Device Role | Core-switch, access-switch, firewall enzovoort. Bepaalt de laag van het apparaat op de kaart, de vorm en het pictogram waarmee de kaart het tekent, en het bereik van waarschuwingsbeleid. | Nee |
| MAC-adres | Het eigen MAC-adres van het apparaat. De kaart gebruikt het om een apparaat dat LLDP noch CDP spreekt op de switchpoort te zetten die het heeft geleerd; zie [Apparaten met alleen ping en hun switchpoort](#apparaten-met-alleen-ping-en-hun-switchpoort). Wordt meestal voor je geleerd uit de ARP-tabel van een router. | Nee |
| Ook een Ping-monitor voor incidenten maken | De sonde pingt het apparaat al en geeft het een status; een Ping-monitor is wat mislukte pings omzet in een incident. Vink het aan en er wordt bij het opslaan een monitor op de hostnaam gemaakt en aan het apparaat gekoppeld. Hij telt mee voor je abonnement, en zijn incidenten blijven uit tot je ze aanzet op de pagina van de monitor. | Nee |

Het aanvinken van de Ping-monitor toont **Ping from probes**, de eigen sondes van de monitor. Die moeten het netwerk van het apparaat bereiken; laat het veld leeg om de standaardsondes van het project te gebruiken. Om voor veel apparaten tegelijk te waarschuwen, gebruik je liever [waarschuwingsbeleid](#waarschuwingsbeleid).

### SNMP (ingeklapt, optioneel)

Laat het ingeklapt en het apparaat wordt alleen gepingd: de ingeklapte sectie zegt dat in één zin. Het apparaat krijgt nog steeds een status vanaf zijn eerste poll en staat nog steeds in zijn locatie en op de kaart, maar heeft geen interfaces, inventaris of gezondheids-OID's tot het inloggegevens heeft. Open de sectie om een community string of een v3-gebruiker te typen, of om een opgeslagen inloggegevensprofiel te kiezen.

:::tabs
@tab SNMP v1 / v2c
| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| SNMP-versie | V1, V2c of V3. | Ja, begint op V2c |
| SNMP Community String | De v1- of v2c-community string, zoals `public`. | Nee: leeg betekent alleen ping |
| SNMP Port | De UDP-poort waarop de agent luistert. Blijft die op 161 staan, dan geldt de poort van het referentieprofiel dat het apparaat gebruikt. | Nee, standaard 161 |
| SNMP Credential Profile | Een opgeslagen set inloggegevens om te gebruiken in plaats van hier inloggegevens te typen. | Nee |
@tab SNMPv3
| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| SNMP v3 Security Level | No Auth, No Priv; Auth, No Priv; of Auth, Priv. | Ja |
| SNMP v3 Username | De beveiligingsnaam (gebruiker) die op het apparaat is ingesteld. | Ja: leeg betekent alleen ping |
| SNMP v3 Authentication Protocol | MD5, SHA, SHA-256 of SHA-512. | Met authenticatie |
| SNMP v3 Authentication Key | De wachtwoordzin voor authenticatie. | Met authenticatie |
| SNMP v3 Privacy Protocol | DES, AES of AES-256. | Met privacy |
| SNMP v3 Privacy Key | De wachtwoordzin voor privacy (versleuteling). | Met privacy |
| SNMP v3 Context | Alleen voor een agent die voor meerdere apparaten op één adres antwoordt, elk in een eigen context: de `VF:128` van een logische Brocade-switch. | Nee |
:::

Inloggegevens die op het apparaat zijn getypt, gaan voor een inloggegevensprofiel dat ernaast is gekozen, en de locatie van het apparaat kan ook een standaardprofiel hebben. Inloggegevens in een profiel worden versleuteld opgeslagen. Inloggegevens die op een apparaat zijn getypt, worden ook versleuteld opgeslagen en door dezelfde leesrechten beschermd.

## Veel apparaten tegelijk wijzigen

Een discovery-scan van het netwerk van een klant brengt tientallen apparaten binnen die bij één locatie horen, één rol delen en van één leverancier komen. Je opent ze niet een voor een: selecteer ze in de lijst **Apparaten**, door rijen aan te vinken of alle apparaten te selecteren die aan de filters voldoen, en open **Bulkacties**.

| Actie | Wat ze doet |
| --- | --- |
| **Locatie instellen** / **Locatie wissen** | Verplaatst elk geselecteerd apparaat naar de locatie die je kiest, waar het meetelt voor de gezondheid van de locatie; een apparaat zonder eigen sonde neemt de standaardsonde van de locatie over. **Locatie wissen** haalt ze uit hun locaties. Een apparaat dat aan een locatietoewijzingsregel voldoet, gaat bij zijn volgende poll terug naar de locatie van de regel, dus voeg voor apparaten die discovery blijft vinden liever een regel toe onder **Netwerk → Regels → Regels voor locatietoewijzing**; het dialoogvenster **Locatie instellen** linkt ernaar. |
| **Apparaatrol instellen** / **Apparaatrol wissen** | Geeft elk geselecteerd apparaat dezelfde rol, zoals de twintig switches die allemaal "Access Switch" zijn. Rollen zijn die van het project, onder **Netwerk → Instellingen → Apparaatrollen**, waar het dialoogvenster naar linkt. **Apparaatrol wissen** leidt de rol van elk apparaat opnieuw af uit zijn SNMP-identiteit. |
| **Monitors aanmaken** | Geeft elk geselecteerd apparaat een monitor van het sjabloon dat je kiest, zoals een import dat doet: de monitor van een netwerkapparaatsjabloon leest de bevragingen van het apparaat, en die van een Ping-, IP-, poort- of NTP-sjabloon controleert het eigen adres van het apparaat. Een apparaat dat al een monitor van dat sjabloon heeft, of een van dezelfde soort die hetzelfde controleert, houdt die en krijgt geen tweede. |
| **Leverancierssjabloon toepassen** | Voegt de gezondheids-OID's en SNMP-tabellen van een [leverancierssjabloon](#gezondheidssjablonen-van-leveranciers) toe aan elk geselecteerd apparaat. **Per apparaat de leverancier herkennen**, de eerste keuze in het dialoogvenster, kiest het sjabloon van elk apparaat op basis van wat zijn SNMP-walk meldt, zodat een gemengde selectie overal het juiste krijgt; of kies één sjabloon voor allemaal. |

Elke actie is één dialoogvenster en één keer opslaan voor de hele selectie, en elk apparaat doorloopt dezelfde controles als een bewerking op zijn eigen pagina Instellingen: rechten, het label- en eigenaarsbereik van je rol, en de limieten voor wat een apparaat mag verzamelen.

**Leverancierssjabloon toepassen** laat zien wat het gaat doen voordat het iets doet: hoeveel apparaten welk sjabloon krijgen, en hoeveel het met rust laat en waarom. Het voegt toe aan wat elk apparaat al verzamelt en verwijdert niets, en een apparaat dat al alles uit het sjabloon heeft, wordt niet opnieuw weggeschreven. Het laat met rust: een apparaat met een gekoppelde monitor (niets pollt het), een apparaat dat gekoppeld is aan een [OID Collection Template](#sjablonen-voor-oid-verzameling) (het sjabloon bepaalt wat het verzamelt, dus voeg de OID's van de leverancier daar toe) en, bij herkennen, een apparaat dat nog niet via SNMP is gewalkt of waarvan de leverancier geen sjabloon heeft.

**Monitors aanmaken** draait op de server, tot 5.000 apparaten tegelijk, en het dialoogvenster sluiten stopt het niet. Het dialoogvenster telt de monitors terwijl elk ervan wordt aangemaakt, al aanwezig blijkt of mislukt, en **Stoppen** stopt de uitvoering na het apparaat dat nu zijn monitor krijgt. **Opnieuw proberen** probeert alleen de apparaten opnieuw die mislukten, en het nog eens uitvoeren op dezelfde apparaten maakt niets twee keer aan. Een apparaat dat zijn status krijgt van een eraan gekoppelde monitor, krijgt geen netwerkapparaatmonitor, omdat niets het pollt. Elke monitor telt mee voor je abonnement: met een abonnement zonder ruimte start de uitvoering niet, en als het halverwege volloopt, worden de resterende apparaten vermeld als apparaten die geen monitor hebben gekregen, met de reden, om opnieuw te proberen zodra er ruimte is.

Als een actie klaar is, somt ze op hoeveel apparaten zijn gewijzigd, welke mislukten en waarom — een apparaat dat je rol niet mag bewerken, een lijst boven haar limiet — en welke ze niet heeft gewijzigd en waarom: een apparaat dat al in die locatie of rol zat, of een dat het leverancierssjabloon met rust laat.

De andere bulkacties komen aan bod waar ze thuishoren: **Set OID Collection Template** onder [OID Collection Templates](#sjablonen-voor-oid-verzameling), **SNMP-walk** onder [Veel apparaten tegelijk walken](#veel-apparaten-tegelijk-walken), **Set SNMP Credential Profile**, **Switch to Probe Polling** en **Create Ping Monitors** onder [In bulk](#in-bulk), en **Shorten Names to Hostname** onder [Hoe ontdekte apparaten hun naam krijgen](#hoe-ontdekte-apparaten-hun-naam-krijgen).

## Wat een poll echt doet

Elke poll van een door een sonde gepold apparaat is een ping. Als het apparaat bruikbare SNMP-inloggegevens heeft, voert de sonde ook een volledige SNMP-walk uit. De twee lopen naast elkaar en de walk wacht nooit op de ping, dus SNMP-apparatuur achter een ACL die ICMP laat vallen, meldt nog steeds **Online**.

De sonde pingt de IPv4-apparaten waarvan de polls tegelijk beginnen vanuit één `fping`-proces, met de twee echo's met een seconde ertussen die `ping` elk zou sturen. Een apparaat dat op geen van beide antwoordt, wordt nog een keer gepingd met de `ping` van het besturingssysteem, die meldt waarom. Apparaten die met een hostnaam of een IPv6-adres zijn opgegeven, en alle apparaten op een sonde zonder `fping`, worden gepingd met `ping`, wat de sonde meer CPU kost.

Een sonde die geen pings kan versturen, maakt in plaats daarvan verbinding met TCP-poort `80` van het apparaat. Een apparaat dat de verbinding accepteert of weigert, is **Online**, en een apparaat dat daar eerder antwoordde en nu stil blijft, is **Offline**. De stilte van een apparaat dat daar nooit heeft geantwoord, zegt niets, want niemand heeft het gepingd: met SNMP-inloggegevens beslist alleen de walk, en zonder die gegevens houdt het apparaat de status die het had, worden zijn monitors niet beoordeeld en krijgen hun eigenaren na 15 minuten bericht. Zonder pings worden de roundtriptijd en het pakketverlies niet gemeten. Zie [Wat een sonde nodig heeft om te pingen](/docs/probe/custom-probe#wat-een-sonde-nodig-heeft-om-te-pingen).

| Resultaat | Apparaat met alleen ping | Apparaat met SNMP-inloggegevens |
| --- | --- | --- |
| Status (Up of Down) | Uit de ping | Uit de ping of de walk: één van beide die antwoordt is genoeg |
| Ping-rondetijd en pakketverlies | Vastgelegd als apparaatmetrieken | Vastgelegd als apparaatmetrieken |
| SNMP-responstijd | — | De tijd van de walk, nooit die van de ping |
| Interfaces, buren, endpoints | — | Uit een geslaagde walk |
| Systeemidentiteit, leverancier, model, serienummer | — | Uit een geslaagde walk |
| Gezondheids-OID's en SNMP-tabellen | — | Uit een geslaagde walk |

Bruikbare inloggegevens zijn een v1- of v2c-set met een community string, of een v3-set met een gebruikersnaam, gevonden via de [keten van inloggegevens](#snmp-inloggegevens-en-inloggegevensprofielen). Een lege set wordt overgeslagen, dus een apparaat wordt nooit gewalkt met een gegokte standaardcommunity.

Pakketverlies hergebruikt de reeks van de [Ping-monitor](/docs/monitor/ping-monitor), zodat het overal in het product hetzelfde leest. De rondetijd heeft een eigen reeks, `oneuptime.monitor.ping.round.trip.time`, omdat op een netwerkapparaat de gewone responstijd die van de SNMP-walk is. De pagina **Metrieken** van het apparaat toont interfacebenutting en gezondheids-OID's in grafieken; de rondetijd van het laatste uur staat in het zijpaneel van het apparaat op de kaart.

### Apparaten per locatie in grafieken

Elke metriek van een apparaat, ook die van zijn poorten, zijn OID's en zijn SNMP-tabellen, heeft deze attributen:

| Attribuut | Wat het noemt |
| --- | --- |
| `networkDeviceId`, `deviceName` | Het apparaat |
| `probeId` | De sonde die het heeft gepolld |
| `siteId`, `siteName` | De [locatie](/docs/monitor/network-sites) waar het apparaat staat |
| `siteCode` | De code van die locatie, als zij er een heeft |

Zo kan één grafiek je locaties vergelijken, en een locatie die je later toevoegt komt er vanzelf bij. Kies `siteName` onder **Groeperen op** in de [Metriekverkenner](/docs/telemetry/metrics-explorer) of in de grafiek van een dashboard, of schrijf het in [PromQL](/docs/telemetry/promql):

```text title="PromQL"
# Average round-trip time of each site's devices
avg by (siteName) (oneuptime_monitor_ping_round_trip_time)
```

Een apparaat dat je verplaatst telt vanaf zijn volgende poll mee op zijn nieuwe locatie, en een locatie die je hernoemt gaat verder als een nieuwe lijn onder haar nieuwe naam. `siteId` blijft gelijk, dus filter daarop waar een naam kan veranderen. Een apparaat zonder locatie heeft geen van de drie.

### "SNMP failing" is niet "Down"

Een apparaat dat op ping antwoordt maar waarvan de walk mislukt, is **Online**, gemarkeerd met **SNMP failing**, en beide helften tellen:

- Het is bereikbaar omdat er iets antwoordt op dat adres. Het rood kleuren zou een apparaat dat prima draait in je incidenttelling zetten.
- Het is SNMP failing omdat zijn interfaces, inventaris en gezondheids-OID's niet meer worden ververst, bijna altijd door inloggegevens, een uitgeschakelde SNMP-agent of een ACL. Niets anders op de pagina zou je vertellen dat de getallen bevroren zijn.

Een apparaat waarvan zowel de ping als de walk mislukt, is gewoon **Offline**, dus de markering staat altijd naast een groene status.

Monitors maken op dezelfde manier onderscheid tussen de twee. **Apparaat is bereikbaar (ICMP)** beoordeelt de ping van de poll op zichzelf, en een nieuwe netwerkapparaatmonitor geeft een waarschuwing, geen incident, en blijft online als SNMP niet werkt op een apparaat dat op ping antwoordt: zie [De criteria van een nieuwe monitor](#de-criteria-van-een-nieuwe-monitor).

### De status van een apparaat lezen

Elke plek die een apparaat toont — de lijst Apparaten, de Apparaten-pagina van een locatie, het overzicht, de kaart — gebruikt dezelfde drie oordelen en dezelfde toevoegingen ernaast.

| Oordeel | Betekent |
| --- | --- |
| **Online** | De laatste poll (ping of SNMP), of de gekoppelde monitor, heeft het apparaat bereikt. |
| **Offline** | De laatste poll (ping of SNMP), of de gekoppelde monitor, kon het apparaat niet bereiken. |
| **In behandeling** | Geen oordeel: nooit gepolld, pollen uit, geen sonde toegewezen, geen monitor gekoppeld, of de gekoppelde monitor staat uit of is gearchiveerd. |

| Toevoeging | Verschijnt wanneer | Wat te doen |
| --- | --- | --- |
| **Verouderd** | Er is al ruim langer dan het interval van het apparaat geen poll geprobeerd. | Controleer of de sonde van het apparaat online is en haar vloot bijhoudt. Zolang zijn sonde achterloopt, houden de monitors van het apparaat hun status tot zijn poll komt. |
| **Pollen uit** | Het pollen van het apparaat staat uit, dus niets controleert het: het heeft geen status, en zijn locatie laat het buiten beschouwing. | Zet **Polling Enabled** weer aan; na zijn volgende poll heeft het apparaat weer een status. |
| **Geen sonde** | Het apparaat wordt door een sonde gepolld maar heeft er geen. | Wijs een sonde toe die het kan bereiken; tot dan pollt niets het. |
| **Geen monitor** | Het apparaat gebruikt de [override met gekoppelde monitor](#de-override-met-gekoppelde-monitor) en er is niets gekoppeld. | Koppel een monitor, of zet het terug op pollen door de sonde. |
| **SNMP failing** | Bereikbaar via ping, maar de laatste SNMP-walk is mislukt. | Controleer de inloggegevens, de SNMP-agent of een ACL. |
| **Bewaking uit** | De bewaking van de gekoppelde monitor staat uit, dus het apparaat toont **In behandeling** in plaats van de status waarin de monitor is blijven staan. | Zet de bewaking van de monitor weer aan, of koppel een andere monitor. |
| **Monitor gearchiveerd** | De gekoppelde monitor is gearchiveerd, dus het apparaat toont **In behandeling** in plaats van de status waarin de monitor is blijven staan. | Haal de monitor uit het archief, of koppel een andere monitor. |

De lijst **Apparaten** heeft een filter **SNMP** met drie waarden: **OK** (de laatste walk is gelukt), **Mislukt** (de laatste walk is mislukt) en **Not configured** (alleen ping, geen inloggegevens, of nooit gepolld). "Welke apparaten hebben inloggegevens die niet meer werken" is één klik. De kolom **Interfaces (online / uitgevallen)** van de lijst toont **Geen SNMP** in plaats van `0 / 0` voor een apparaat dat gepingd en nooit gewalkt wordt: nul werkende poorten zou een andere bewering zijn, en een onjuiste. De kolom toont **Niet gelezen** als **Walk Interfaces** uit staat, en een streepje als niemand het apparaat pollt.

## SNMP-inloggegevens en inloggegevensprofielen

Een apparaat wordt gewalkt met de eerste bruikbare set inloggegevens die in deze volgorde wordt gevonden, en het zoeken stopt bij de eerste treffer:

```mermaid title="Welke inloggegevens een walk gebruikt"
flowchart TB
    Own{"Inloggegevens<br/>getypt op<br/>het apparaat?"}
    Profile{"Een inloggegevensprofiel<br/>op het apparaat?"}
    Site{"Een standaardprofiel<br/>op zijn locatie?"}
    WalkOwn["Walk met die van<br/>het apparaat zelf"]
    WalkProfile["Walk met<br/>dat profiel"]
    WalkSite["Walk met het profiel<br/>van de locatie"]
    PingOnly["Alleen ping"]
    Own --->|"Ja"| WalkOwn
    Own -->|"Nee"| Profile
    Profile --->|"Ja"| WalkProfile
    Profile -->|"Nee"| Site
    Site --->|"Ja"| WalkSite
    Site -->|"Nee"| PingOnly
```

De locatiestap leest de eigen locatie van het apparaat en verder niets: een apparaat in een Unit neemt geen profiel over dat op de Region erboven is ingesteld. De standaardsonde van een locatie reikt wel omlaag in de boom, omdat een sonde één keer naar het apparaat wordt gekopieerd terwijl inloggegevens bij elke poll opnieuw worden gelezen; [Netwerklocaties](/docs/monitor/network-sites#monitoringstandaarden) heeft de details.

De **SNMP Port** hoort bij het apparaat, niet bij zijn inloggegevens, en geldt dus met welke daarvan het apparaat ook wordt gewalkt. Een apparaat waarvan de poort op 161 blijft staan, wordt gewalkt op de poort van het profiel waar zijn inloggegevens vandaan komen, en zonder profiel op 161. Zijn pagina **Instellingen** zegt welke poort dat is.

### De pagina SNMP-inloggegevens

**Netwerk → Instellingen → SNMP-inloggegevens** bevat de inloggegevensprofielen van het project. Een profiel is één benoemde set — een v1- of v2c-community string, of een v3-gebruiker met zijn beveiligingsniveau, protocollen en sleutels — waar zoveel apparaten en locaties naar verwijzen als je wilt. Er wordt niets naar de apparaten gekopieerd, dus een community string wijzigen is hier één bewerking, en elk apparaat dat het profiel gebruikt, pakt de nieuwe waarde op bij zijn volgende poll.

Geheimen in een profiel worden versleuteld opgeslagen, en alleen rollen die de eigen inloggegevens van een apparaat mogen lezen, mogen ze lezen. Een apparaat of locatie die zijn profiel toont, toont de naam en versie van het profiel, nooit de geheimen.

Een profiel waar een apparaat of locatie nog naar verwijst, kan niet worden verwijderd: het verwijderen wordt geweigerd met een telling van wat in de weg zit. Zet die apparaten en locaties op een ander profiel, of wis het profiel erop, en verwijder het dan.

### Een apparaat terugzetten naar alleen ping

Op de pagina **Instellingen** van het apparaat heeft **Instellingen bewerken** een selectievakje **Ping only — clear this device's own SNMP credentials** in de stap **SNMP-inloggegevens**. Het wist bij het opslaan de eigen community string en v3-gebruikersnaam van het apparaat. Het bestaat omdat het juiste veld leegmaken niet vanzelfsprekend is: een v3-apparaat blijft walkbaar zolang zijn gebruikersnaam blijft bestaan, wat je verder ook leegmaakt.

Het wissen van de eigen inloggegevens van het apparaat wist geen profiel. Als het apparaat of zijn locatie er nog een noemt, wordt het apparaat daar verder mee gewalkt; wis ook het profiel om het apparaat alleen te laten pingen.

### In bulk

Selecteer apparaten in de lijst **Apparaten** en gebruik:

- **Set SNMP Credential Profile** / **Clear SNMP Credential Profile**: een profiel aan een selectie koppelen, of het eraf halen.
- **Switch to Probe Polling**: voor apparaten met de override met gekoppelde monitor. Kies een sonde, en elk geselecteerd apparaat wordt vanaf dan volgens zijn schema gepingd, en gewalkt zodra het inloggegevens heeft. Een al gekoppelde monitor blijft gekoppeld; de status van het apparaat komt nu van de sonde.
- **Create Ping Monitors**: voor apparaten met de override met gekoppelde monitor; maakt een Ping-monitor op de hostnaam van elk apparaat en koppelt die, zodat het apparaat Up of Down toont.

De pagina **Apparaten** toont een banner als het project apparaten bevat met de override met gekoppelde monitor waaraan niets is gekoppeld — apparaten die niets pollt en waarover niets rapporteert — en linkt naar de selectie die ze oplost.

### SNMPv3-contexten

Een agent kan voor meerdere apparaten op één adres antwoorden, elk in een eigen SNMPv3-context: een Brocade-chassis met Virtual Fabrics antwoordt voor elke logische switch in de context `VF:` en zijn fabric-ID. Voeg per logische switch een apparaat op dat adres toe, met SNMP v3, en stel voor elk de **SNMP v3-context** in op zijn pagina **Instellingen**; een apparaat zonder context wordt gepolld in de standaardcontext van de agent. De context hoort bij het apparaat, niet bij zijn referenties, en geldt dus met elk referentieprofiel dat het apparaat gebruikt. Hetzelfde geldt voor zijn **SNMP Port**, tenzij die op 161 blijft staan.

Een sonde van vóór de SNMPv3-contexten zou in plaats daarvan de standaardcontext pollen, dus tot hij is bijgewerkt pingt hij zo'n apparaat alleen. Elke SNMPv3-trap noemt ook zijn context en gaat alleen af op het apparaat dat in die context wordt gepolld; een trap in een context waarin geen apparaat wordt gepolld, wordt als niet gekoppeld gelogd.

## Standaardinstellingen voor monitoring van een locatie

Een [netwerklocatie](/docs/monitor/network-sites#monitoringstandaarden) heeft twee standaarden voor haar apparaten. Haar **Standaardsonde** wordt gekopieerd naar een apparaat dat in de locatie wordt aangemaakt, of ernaartoe wordt verplaatst, zonder eigen sonde. Haar **Standaardprofiel voor SNMP-inloggegevens** wordt bij elke poll gelezen van een apparaat in de locatie dat geen eigen inloggegevens heeft. Stel beide in op een locatie en een apparaat daar kan met alleen zijn adres worden toegevoegd, en wordt vanaf zijn eerste poll gepingd en gewalkt. De handleiding over locaties vertelt hoe ver elke standaard in de locatieboom omlaag reikt.

## De override met gekoppelde monitor

Sommige apparatuur kan geen sonde bereiken of zinvol pingen: een apparaat achter een NAT, een appliance waarvan de gezondheid beter met een HTTP-controle te beoordelen is, een dienst waarvan het echte signaal een poortcontrole is. Daarvoor heeft **Instellingen bewerken** op de pagina **Instellingen** van het apparaat een **Bewakingsmethode**:

| Methode | Wat het betekent |
| --- | --- |
| **Sonde** | De standaard. Gepingd door de toegewezen sonde volgens haar schema, en via SNMP gewalkt als het inloggegevens heeft. |
| **Gekoppelde monitor** | De status van een bestaande monitor is de status van dit apparaat. |

Een apparaat op **Gekoppelde monitor** zetten, stopt het pollen ervan. De sonde, het interval en de pollschakelaar verdwijnen van de kaart **Polling & Data Collection**, de oude pollresultaten van het apparaat worden gewist, en de status komt van de monitor die je koppelt. Er een koppelen is optioneel: tot je dat doet, toont het apparaat **In behandeling**, gemarkeerd met **Geen monitor**.

Terugzetten naar **Sonde** herstelt het pollen en vraagt om een sonde. Een monitor die gekoppeld was, blijft gekoppeld en blijft waarschuwen; hij bepaalt alleen niet langer de status van het apparaat.

De meeste apparaten hebben dit niet nodig. Elk door een sonde gepold apparaat heeft al een bereikbaarheidsstatus, dus je hoeft geen Ping-monitor te koppelen om er een te krijgen; koppel een monitor als je de incidenten van die monitor wilt.

## Pollen en gegevensverzameling

Pollen staat op de pagina **Instellingen** van het apparaat, op de kaart **Polling & Data Collection** (**Opvragen bewerken**). De standaarden passen bij een nieuw apparaat, dus dat hoeft niet afgesteld te worden:

| Instelling | Beschrijving | Standaard |
| --- | --- | --- |
| Sonde | De sonde die het apparaat pollt. | Ingesteld bij het toevoegen van het apparaat |
| Polling Enabled | De sonde pollt het apparaat volgens het schema hieronder. Zet het uit om het pollen te pauzeren zonder het apparaat te verwijderen. Zolang het uit staat, heeft het apparaat geen status en laat zijn locatie het buiten beschouwing. | Aan |
| Polling Interval (Minutes) | Hoe vaak de sonde het apparaat pollt. Minimaal 1 minuut. | 5 |
| Walk Interfaces | Walkt bij elke poll de interfacetabellen (IF-MIB): status, bandbreedte, benutting en fouten van elke poort, plus LLDP- en CDP-buren voor de kaart. Zolang het uit staat, heeft het apparaat geen interfacetellingen. | Aan |
| Collect Connected Endpoints | Walkt ook de ARP- en bridge-forwardingtabellen om te vinden wat op het apparaat is aangesloten: pinautomaten, printers, telefoons, laptops. Vanuit een ARP-tabel vult het ook het MAC-adres in van apparaten die op die adressen zijn geregistreerd. Kost extra walks per poll. | Uit |
| OID Collection Template | Een gedeelde, benoemde OID-lijst die het apparaat verzamelt. Het sjabloon bewerken wijzigt elk gekoppeld apparaat bij zijn volgende poll. | Geen |
| Device-Specific Health OIDs | Extra OID's die alleen dit apparaat verzamelt, bovenop die van zijn sjabloon. | Geen |
| Auto-Apply Vendor Health Template | Als de leverancier van het apparaat wordt herkend en zijn eigen OID-lijst leeg is, vult het de lijst bij de volgende poll met het sjabloon van de leverancier. | Uit; aan voor apparaten die discovery importeert |
| Device-Specific SNMP Tables | Extra [SNMP-tabellen](#snmp-tabellen) die alleen dit apparaat walkt, bovenop die van zijn sjabloon. Een tabel met dezelfde sleutel als een sjabloontabel vervangt die op dit apparaat. | Geen |

Alles vanaf **Walk Interfaces** omlaag heeft SNMP-inloggegevens nodig: op een apparaat met alleen ping worden die instellingen bewaard en is er geen walk om ze op toe te passen.

Een sonde bevraagt tot `PROBE_NETWORK_DEVICE_POLL_CONCURRENCY` apparaten tegelijk, standaard 25, en vraagt om meer zodra er ruimte is, zodat elk apparaat op zijn interval wordt bevraagd, hoe groot de vloot ook is. De volgende bevraging van een apparaat telt vanaf een halve minuut vóór de vorige, zodat het aan de beurt is als de sonde zoveel minuten later vraagt, op welk moment van de minuut ze ook vraagt. Als er meer apparaten aan de beurt zijn dan de sonde kan bevragen, toont haar **Status** **Loopt achter** en toont haar pagina **Bevragingen van netwerkapparaten**: [Een sonde loopt achter](/docs/probe/custom-probe#een-sonde-loopt-achter) zegt hoe ze de achterstand inhaalt. De sonde bevraagt eerst de apparaten die het langst hebben gewacht, en een apparaat dat op zijn beurt wacht, heet niet offline: zijn monitors houden hun status tot zijn poll komt (zie [Eén apparaat tegelijk](#eén-apparaat-tegelijk)).

### Interfaces walken

Met **Walk Interfaces** aan en gevonden inloggegevens volgt elke poll per interface de operationele en administratieve status, bits in en uit, benutting en fouten. Dezelfde walk verzamelt de LLDP- en CDP-buren voor de kaart. De buren, en het model, het serienummer en de firmware die uit ENTITY-MIB worden gelezen, veranderen alleen als iemand een kabel verplaatst of hardware vervangt. Daarom leest de sonde ze bij de eerste poll van een apparaat, daarna één keer per uur, en opnieuw bij de eerste poll nadat het apparaat is herstart of antwoordt met een andere systeemnaam, beschrijving of `sysObjectID`; de polls daartussen houden vast wat ze het laatst heeft gelezen. Een apparaat met **Collect Connected Endpoints** aan leest zijn buren bij elke poll.

Demp een interface op de pagina **Interfaces** van het apparaat, voor een labpoort of een bewust losgekoppelde verbinding, en hij blijft in de inventaris maar valt buiten waarschuwingen en metrieken. Een mislukte walk wist nooit half wat verzameld was: de laatste momentopname van de interfaces blijft staan, en het apparaat krijgt de markering **SNMP failing** zodat niemand haar voor een actuele aanziet.

### Gezondheidssjablonen van leveranciers

In de editor **Health OIDs** past **Vendor Health Template** een kant-en-klare set OID's toe voor de leverancier van het apparaat. Veel sjablonen leveren ook [SNMP-tabellen](#snmp-tabellen) mee, toegevoegd met **Add a Vendor's Tables** in de editor **SNMP-tabellen**.

| Leverancierssjabloon | Gezondheids-OID's | SNMP-tabellen |
| --- | --- | --- |
| Generic (Host Resources MIB) | CPU-belasting, totaal en beschikbaar RAM, load average | CPU-kernen (één rij per kern, hoe het platform ze ook nummert) |
| Arista EOS | CPU-belasting, load average, totaal en beschikbaar RAM | — |
| Brocade Fabric OS (SAN switches) | Switchstatus, firmwareversie, CPU, geheugen | Switchstatus, sensoren (temperatuur, ventilatoren, voedingen), vervangbare onderdelen (FRU's) |
| Cambium Networks cnMatrix | CPU, RAM, flash, temperatuur, voedingsspanning | Ventilatoren, PoE-poorten, redundante voeding |
| Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | CPU, vrij geheugen, wifi-clients, verbinding met cnMaestro | Wifi-radio's (band, kanaal, breedte, zendvermogen, clients, ruisvloer, airtime, toestand), SSID's |
| Cisco IOS / IOS-XE | CPU, gebruikt en vrij geheugen, temperatuur, ventilatortoestand, voedingstoestand | — |
| Cisco MDS 9000 (SAN switches) | CPU, geheugen | Voedingen, modules, ventilatorladen, VSAN's |
| Dell Force10 / OS9 | CPU, geheugen | — |
| Extreme Networks EXOS / Switch Engine | CPU, temperatuur, oververhittingsalarm, voedingstoestand | Voedingen, ventilatoren, geheugen per slot, stackleden |
| Extreme Networks Fabric Engine / VOSS | vIST-sessie, aantal I-SID's | Fabric-adjacencies (IS-IS) genoemd naar de buur, CPU en geheugen per slot, temperatuursensoren, ventilatoren, voedingen |
| Extreme Networks IQ Engine (HiveOS) Access Points | CPU, geheugen, wifi-clients, temperatuur | Wifi-radio's (kanaal, zendvermogen, ruisvloer), SSID's |
| Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Access points, actieve access points, wifi-clients | Access points (toestand, clients, adres, software), wifi-radio's (band, kanaal, breedte, ruisvloer, bezette airtime), WLAN's (SSID, clients) |
| Fortinet FortiGate | CPU, geheugen, schijf | — |
| HPE / Aruba ProCurve | CPU, totaal en vrij geheugen | — |
| HPE Aruba Instant (AOS 8) | Clusternaam, firmwareversie, conductor | Access points (status, model, CPU, geheugen), wifi-radio's genoemd naar het access point (kanaal, zendvermogen, ruisvloer, benutting, clients, toestand), SSID's (clients) |
| HPE Aruba Mobility Controller (AOS 8) | Access points, wifi-clients, rol van de controller | Access points (status, model, AP-groep), wifi-radio's genoemd naar het access point (band, kanaal, zendvermogen, benutting, clients, modus), SSID's (clients, access points bereikbaar en onbereikbaar), processors, geheugen |
| Huawei VRP | CPU, geheugen, temperatuur | — |
| Juniper Junos | CPU, geheugenbuffer, temperatuur | — |
| MikroTik RouterOS | CPU-belasting, temperatuur, spanning | — |
| Palo Alto PAN-OS | Management-CPU, sessiebenutting, actieve sessies | — |
| Sophos Firewall (SFOS / XGS) | Geheugen, schijf, swap, HA-toestand en toestand van de peer, IPsec-dienst, CPU-temperatuur (SFOS v22 en later) | IPsec-tunnels (status vereist SFOS v20 en later), CPU-kernen |
| TP-Link Omada Access Points (EAP) | Wifi-clients | — |
| Ubiquiti EdgeOS / EdgeSwitch / UniFi Switches | CPU-belasting, totaal en beschikbaar RAM | — |
| Ubiquiti UniFi Access Points | Geïsoleerde toestand, load average, totaal en beschikbaar RAM | Wifi-radio's (band, airtime), SSID's (band, kanaal, clients, zendvermogen, verbindingskwaliteit), CPU-kernen |

De OID's van het sjabloon worden naar de eigen lijst van het apparaat gekopieerd, waar je ze kunt inkorten of uitbreiden. Nadat de eerste walk de leverancier heeft herkend, biedt het overzicht van het apparaat het bijbehorende sjabloon aan zolang het iets toevoegt, en **Gezondheidscontroles toevoegen** voegt het met één klik toe. Het herkennen leest de `sysObjectID` van het apparaat, en zijn `sysDescr` waar één enterprisenummer twee besturingssystemen huisvest: Extreme Fabric Engine op universele hardware meldt hetzelfde enterprisenummer (1916) als EXOS, en alleen zijn beschrijving (`…-FabricEngine (9.0.4.0)`) onderscheidt ze. UniFi-access points worden op dezelfde manier van de routers van Ubiquiti onderscheiden (`U6-Pro 6.6.50.15098`), ook als oudere firmware antwoordt met de tak van Net-SNMP, en IQ Engine-access points van de Aerohive-switches die hun tak delen (`AP230, HiveOS 8.2r1`).

Apparaten met **Auto-Apply Vendor Health Template** aan krijgen de OID's en tabellen van het sjabloon bij hun eerste poll: apparaten die een auto-importregel binnenbrengt, en apparaten die zijn geïmporteerd vanuit **Resultaten bekijken** met de schakelaar voor het leverancierssjabloon aan, wat zo is tenzij je hem uitzet. Om veel apparaten tegelijk hun sjabloon te geven, zoals een ontdekte vloot van voor de schakelaar bestond, selecteer je ze in de lijst **Apparaten** en gebruik je **Leverancierssjabloon toepassen** (zie [Veel apparaten tegelijk wijzigen](#veel-apparaten-tegelijk-wijzigen)).

Een leverancierssjabloon toepassen is een eenmalige kopie, dus niets verspreidt zich als het sjabloon verandert. Gebruik voor alles voorbij één apparaat liever een **OID Collection Template**; de leverancierssjablonen worden als startpunt aangeboden als je er een maakt.

### Sjablonen voor OID-verzameling

Een **OID Collection Template** (**Netwerk → Instellingen → Sjablonen voor OID-verzameling**) is een benoemde OID-lijst, meestal genoemd naar een apparaattype zoals "Cisco Catalyst 9300", waar zoveel apparaten aan koppelen als je wilt. De koppeling is live, geen kopie: de OID-lijst van een apparaat wordt bij elke poll samengesteld, dus een sjabloon bewerken verandert wat elk gekoppeld apparaat bij zijn volgende poll verzamelt, zonder synchronisatiestap.

Controleer voordat je er een bouwt of je het nodig hebt. Bits in en uit per poort, operationele status, benutting en fouten per seconde worden bij elke poll voor elke poort verzameld zonder enige OID (zie [Interfaces walken](#interfaces-walken)), en zijn al per poort te gebruiken voor waarschuwingen. Sjablonen zijn voor wat niet per poort is: CPU, geheugen, temperatuur, ventilatoren, voedingen, BGP-peers.

Afkomstig van Zabbix:

| Zabbix | OneUptime |
| --- | --- |
| Template | OID Collection Template |
| Item | Een OID op dat sjabloon |
| Discovery-regel "Network interfaces by SNMP" met itemprototypes | Ingebouwd en altijd aan voor de interfacetellers: niets te schrijven |
| Trigger | Monitorcriteria |
| Triggerprototype, één per ontdekte interface | Een criterium met **Interface** op `*`, dat per poort uitwaaiert |
| Discovery-regel over een andere SNMP-tabel (tunnels, radio's, ventilatoren) met itemprototypes | Een [SNMP-tabel](#snmp-tabellen) op het sjabloon |
| Triggerprototype op zo'n tabel | Een criterium SNMP Table Value of SNMP Table Row Is Unhealthy met **Row** op `*` |
| Hostgroep | Labels |
| Actie "Link template on host discovery" | De **OID Collection Template** van een auto-importregel |
| Actie op een hostgroep ("waarschuw op elke switch") | Een [waarschuwingsbeleid](#waarschuwingsbeleid) |

Een OID op een sjabloon wordt verzameld zoals het geschreven staat, dus een OID die één rij van een tabel noemt (`…ifSpeed.3`) verzamelt alleen die rij, wat er ook op index 3 staat op de dag van de poll. Alles wat een lijst is — tunnels, radio's, ventilatoren, buren — hoort in een [SNMP-tabel](#snmp-tabellen), die elke rij walkt en rijen volgt terwijl ze komen en gaan. Interfacegegevens per poort hebben geen van beide nodig: de interfacewalk legt de operationele status, bits in en uit per seconde, benutting en een gecombineerd aantal fouten per seconde vast als reeksen. Fouten per richting, discards, administratieve status en linksnelheid gaan naar de interface-inventaris van het apparaat, maar zijn geen reeksen en kunnen geen waarschuwing opleveren.

Er zijn drie manieren om apparaten te koppelen, en bij een vloot die discovery blijft vinden is de derde het belangrijkst:

- Eén apparaat tegelijk, op de kaart **Polling & Data Collection** van het apparaat.
- In bulk, door apparaten in de lijst **Apparaten** te selecteren en **Set OID Collection Template** te gebruiken. De kolom **Sjabloon** van de lijst toont welke apparaten waaraan gekoppeld zijn.
- Automatisch, door een OID Collection Template in te stellen op een auto-importregel, zodat elk apparaat dat een scan importeert, gekoppeld wordt op het moment dat het wordt aangemaakt.

Een apparaat verzamelt eerst de OID's van zijn sjabloon en daarna zijn eigen **Device-Specific Health OIDs**. Als beide dezelfde OID noemen, wordt die één keer verzameld, met de naam en beschrijving van het apparaat als winnaar, en de sjabloonregels houden hun plek, zodat apparaatspecifieke toevoegingen ze nooit kunnen wegdrukken.

| Limiet | Waarde |
| --- | --- |
| Gezondheids-OID's die een apparaat pollt | 200 |
| OID's op een sjabloon | 150 |
| Eigen OID's van een gekoppeld apparaat | 50 |
| Eigen OID's van een niet-gekoppeld apparaat | 200 |

De limieten tellen op, dus een gekoppeld apparaat kan nooit meer dan 200 OID's pollen. Erover gaan is een validatiefout bij het opslaan, nooit een stille inkorting bij het pollen, en een apparaat koppelen dat al meer dan 50 eigen OID's heeft, wordt geweigerd met een melding die zegt hoeveel je moet verwijderen.

Een sjabloon waar nog apparaten aan gekoppeld zijn, kan niet worden verwijderd. Ontkoppel ze eerst, bijvoorbeeld met de bulkactie **Clear OID Collection Template**, zodat een verwijdering nooit stilletjes de verzameling op een hele vloot stopt.

### Eigen OID's

Voeg alle OID's toe die je bij elke poll wilt verzamelen, op een sjabloon of als apparaatspecifieke toevoegingen:

| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| OID | De numerieke OID, zoals 1.3.6.1.2.1.1.1.0. | Ja |
| Naam | Een herkenbare naam voor de OID, zoals sysDescr. | Nee |
| Beschrijving | Wat de OID voorstelt. | Nee |

Verzamelde waarden worden in grafieken getoond op de pagina **Metrieken** van het apparaat, en de criteria **SNMP-OID-waarde**, **SNMP-OID bestaat** en **SNMP-OID-snelheid (per seconde)** waarschuwen erop. Een teller (Counter32 of Counter64) groeit alleen maar, dus waarschuw op hoe snel hij sinds de vorige poll is gegroeid. De OID-kiezer van die criteria toont de OID's die het gekozen apparaat verzamelt, die van zijn sjabloon en zijn eigen, dus er valt niets te typen.

Lange OID-lijsten worden over meerdere SNMP GET-verzoeken verdeeld, zodat elk in één UDP-datagram past. Als je je OID-lijsten kort hield omdat een oudere versie een apparaat dat `tooBig` antwoordde als offline meldde, hoeft dat niet meer.

### OID's vinden met een SNMP-walk

De pagina **SNMP-walk** van een apparaat, onder **Meer** in zijn menu, toont elke OID waarop het apparaat antwoordt, met type, waarde en, waar OneUptime de MIB kent, naam. Het is de `snmpwalk` die je anders vanuit het netwerk van de sonde zou uitvoeren, uitgevoerd door de eigen sonde van het apparaat met de inloggegevens die OneUptime ervoor bewaart, die nooit je browser bereiken.

Typ een numerieke OID bij **Start-OID** of klik op een van de startpunten eronder: **Alles**, **Systeem**, **Interfaces**, **Hostbronnen** of **Leverancierspecifiek**. Klik daarna op **Walk starten**. De sonde pakt de walk binnen tien seconden op en stuurt één verzoek tegelijk, hoogstens 1.000 OID's in hoogstens 45 seconden, zodat een walk het apparaat nooit overspoelt. Is er meer te lezen, dan leest **Walk voortzetten** de volgende 1.000 vanaf waar hij stopte. Op een apparaat loopt steeds één walk tegelijk, en zijn walks worden twee dagen bewaard.

Elke rij zegt waar zijn OID bekend is: een waarde die een gezondheidssjabloon van een leverancier verzamelt, een kolom van de SNMP-tabel van een leverancierssjabloon, een teller die de interface-walk al voor elke poort in een grafiek toont, of een OID onder de MIB van zijn leverancier. Vanuit een rij:

- **Verzamelen** voegt de OID toe aan de **Device-Specific Health OIDs** van het apparaat: elke poll verzamelt hem vanaf de volgende, en de pagina **Metrieken** van het apparaat toont hem in een grafiek. Op een apparaat dat aan een OID Collection Template is gekoppeld, kan het menu van de rij hem in plaats daarvan aan het sjabloon toevoegen, voor elk apparaat dat het gebruikt.
- **Waarschuwing instellen** verschijnt zodra de OID wordt verzameld en opent een nieuwe netwerkapparaat-monitor voor het apparaat met één criterium op de OID. Een teller begint op **SNMP-OID-snelheid (per seconde)** en een meter op **SNMP-OID-waarde**, elk boven een zelf gekozen drempel; een uptime waarschuwt onder tien minuten (het apparaat is herstart), al het andere wanneer het afwijkt van de gelezen waarde.
- **OID kopiëren**, in het menu van de rij, kopieert de OID.

**Downloaden**, naast de samenvatting van de walk, slaat op wat de walk heeft gelezen als bestand: **snmpwalk-tekst (.txt)**, één OID per regel zoals `snmpwalk -On` die afdrukt, die elk SNMP-hulpmiddel en elke leverancierssupport leest, of **CSV-spreadsheet (.csv)**, met de naam, MIB, het type en de waarde van elke OID. Het bestand bevat elke OID die de walk heeft gelezen, voortgezette walks inbegrepen, wat het filter ook toont, en is genoemd naar het apparaat, de subboom en het tijdstip waarop het is opgeslagen. Iedereen die de laatste walk van het apparaat kan lezen, kan hem downloaden.

Een mislukte walk zegt waarom, en wat je moet controleren: een apparaat dat niet antwoordt (SNMP uit, UDP 161 geblokkeerd of, bij v1 en v2c, een verkeerde communitystring, die een agent zonder melding negeert), een SNMPv3-gebruiker, -wachtwoord of -protocol dat het apparaat weigerde, of een deel van de boom dat de SNMP-view van de inloggegevens weglaat. Een walk die halverwege stopt, houdt wat hij las. Een walk vraagt de machtiging **Create Network Device Diagnostic** en een sonde die recent genoeg is voor SNMP-walks: bij een oudere vraagt de pagina je die bij te werken.

### Veel apparaten tegelijk walken

Als één waarde telt voor een hele vloot, zoals de CPU van elke router of de temperatuur van elke switch op een locatie, voer de walk dan op de apparaten samen uit in plaats van op één apparaatpagina tegelijk. Selecteer ze in de lijst **Apparaten**, door rijen aan te vinken of alle apparaten te selecteren die aan de filters voldoen, en gebruik **SNMP-walk** in **Bulkacties**. Of klik op **Vergelijken met andere apparaten** in het menu van een OID op de eigen pagina **SNMP-walk** van een apparaat: de pagina opent met dat apparaat gekozen en die OID als startpunt, en jij voegt de rest toe. De pagina staat ook onder **Netwerk → Geavanceerd → SNMP-walk**, waar je apparaten een voor een kiest of elk apparaat met een label.

Elk apparaat wordt gewalkt zoals zijn eigen pagina dat doet: door zijn eigen sonde, met de SNMP-inloggegevens die OneUptime ervoor bewaart (v1, v2c of v3, van het apparaat, zijn inloggegevensprofiel of zijn locatie), hoogstens 1.000 OID's per apparaat. Er worden tot 50 apparaten tegelijk gewalkt. Begin bij één OID om die waarde op elk apparaat te controleren, of bij een subboom om te vergelijken wat de apparaten eronder aanbieden. Het antwoord van elk apparaat verschijnt zodra het binnenkomt, en de pagina wacht tot vijf minuten op de traagste sonde.

De resultaten tonen elke OID waarop een apparaat antwoordde, één OID per rij:

- **Beantwoord door** zegt hoeveel van de apparaten waarvan de walk de OID bereikte erop antwoorden, en klapt open naar de eigen waarde van elk apparaat. Een apparaat waarvan de walk vóór de OID bij zijn limiet stopte, telt nooit als een apparaat zonder die OID.
- Een waarde die elk apparaat hetzelfde leest, wordt één keer getoond; getallen die verschillen, worden getoond als de laagste en de hoogste, en tekst die verschilt als het aantal verschillende waarden.
- **Alleen OID's waarop sommige apparaten niet antwoorden**, naast het filter, houdt alleen de OID's over die een deel van de vloot niet heeft.
- **Verzamelen op 12 apparaten** voegt de OID toe aan elk apparaat dat erop antwoordt en hem nog niet verzamelt, zoals **Verzamelen** dat op één apparaat doet: één keer per apparaat, nooit twee keer, en een apparaat dat weigert, bijvoorbeeld omdat zijn lijst vol is, wordt met de reden genoemd terwijl de andere gewoon doorgaan. Als die apparaten aan een OID Collection Template zijn gekoppeld, kan het menu van de rij de OID in plaats daarvan aan het sjabloon toevoegen, voor elk apparaat dat het gebruikt.

Boven de resultaten staat elk apparaat waarvan de walk niet is voltooid, met de reden en wat je moet oplossen: geen sonde, geen SNMP-inloggegevens, geweigerde inloggegevens, geen antwoord of geen rapport van zijn sonde. De naam van een apparaat opent zijn eigen pagina **SNMP-walk** op deze walk ervan, waar **Walk voortzetten** verder leest en **Waarschuwing instellen** een nieuwe monitor opent. **CSV downloaden** slaat elke OID van elk apparaat op in één bestand, met de naam van het apparaat in de eerste kolom. Het adres van de pagina bewaart de apparaten en de OID, zodat herladen of een gedeelde link dezelfde walk opent, en de walks worden twee dagen bewaard.

### SNMP-tabellen

Een deel van wat een apparaat weet, is een lijst: één rij per IPsec-tunnel, wifi-radio, SSID, fabric-buur, ventilator of voeding. Een SNMP-tabel wordt gedefinieerd door haar kolommen, en elke rij wordt bij elke poll gewalkt, dus een tunnel die wordt toegevoegd, hernoemd of verwijderd, wordt gevolgd zonder dat iemand iets bewerkt.

| Veld | Wat het doet |
| --- | --- |
| Naam en sleutel | Hoe de tabel heet. De sleutel (letters, cijfers en underscores, gemaakt van de naam als hij leeg blijft) is wat criteria, metrieken en sjabloonvariabelen gebruiken, dus een tabel hernoemen breekt nooit een waarschuwing. |
| Soort | Wat de rijen zijn: VPN-tunnels, wifi-access points, wifi-radio's, wifi-SSID's, routeringsburen, hardware of generiek. De wifi-soorten voeden de [Wi-Fi-pagina](#het-tabblad-wi-fi) van het apparaat. |
| Kolommen | De kolom-OID's om te verzamelen (de OID van de tabelentry plus het kolomnummer, zoals `1.3.6.1.4.1.2604.5.1.6.1.1.1.1.9` voor de status van een Sophos-tunnel), elk met een naam en optioneel een eenheid, een rol (status, band, kanaal, kanaalbreedte, zendvermogen, clients, ruisvloer, benutting, SSID), waardelabels en gezonde waarden. |
| Rijnamen | Optionele kolommen waarvan de waarden elke rij een naam geven, zoals de verbindingsnaam van een tunnel. Zonder die kolommen worden rijen naar hun index genoemd. Een naam kan komen uit een zustertabel die de index deelt (Fabric Engine noemt IS-IS-adjacencies naar `rcIsisAdjHostName`), of uit een oudertabel waarvan de index het begin is van die van deze tabel (Aruba Instant noemt elke radio naar zijn access point). Een tabel die op een naam is geïndexeerd (ArubaOS indexeert zijn SSID's op de SSID) wordt genoemd naar haar gedecodeerde index. |
| Rijlimiet | Hoeveel rijen er bewaard blijven: standaard 100, maximaal 250. |

Getallen worden als getallen gelezen, en tekst die met een getal begint, wordt als dat getal gelezen (`"36"`, `"-95 dBm"`, `"80MHz"`), omdat veel leveranciers getallen in strings zetten. Zet het waardetype van een kolom op **Text only** voor waarden die alleen numeriek lijken. **Value labels** maken van codes woorden (`0=inactive, 1=active`): de ruwe waarde blijft wat in grafieken komt en wordt vergeleken, het label is wat wordt getoond. **Healthy values** (`1`) zeggen welke waarden betekenen dat alles goed is: ze kleuren de rij op de pagina **SNMP-tabellen** van het apparaat en sturen het criterium **SNMP-tabelrij is ongezond** aan.

Sommige kolommen van leverancierssjablonen **passen** ook het getal aan dat ze lezen, voor MIB's die een waarde in een eigen eenheid bewaren: ArubaOS meldt het zendvermogen verdubbeld (gelezen × 0.5), Aruba Instant de ruisvloer zonder teken (× −1), Aerohive de ruisvloer plus 256 (− 256), en de controller van Extreme de kanaalbreedte in stappen van 20 MHz (× 20). Het aangepaste getal is wat wordt getoond, in grafieken gezet en vergeleken, dus **Noise Floor Groter dan -80** betekent bij elke leverancier hetzelfde, en de tabeleditor toont de berekening onder de kolom.

Tabellen komen van een [OID Collection Template](#sjablonen-voor-oid-verzameling), gedeeld door elk gekoppeld apparaat (tot 10 tabellen), of van het apparaat zelf onder **Device-Specific SNMP Tables** (tot 10 extra). Ze worden bij elke poll op sleutel samengevoegd, sjabloon eerst, en een apparaattabel met dezelfde sleutel vervangt die van het sjabloon. Beide editors bieden **Add a Vendor's Tables**.

De sonde walkt elke kolom als subboom, binnen een budget van 30 seconden dat alle tabellen op het apparaat delen. Een tabel die niet gewalkt kan worden, zegt waarom en laat de poll nooit mislukken: de pagina **SNMP-tabellen** van het apparaat houdt haar laatste goede rijen en meldt dat de laatste walk mislukte, terwijl criteria alleen beoordelen wat deze walk opleverde, dus een time-out wordt nooit gelezen als een lege tabel. Elke numerieke cel wordt vastgelegd als de metriek `oneuptime.monitor.snmp.table.value`, met de attributen `snmpTableKey`, `snmpTableName`, `snmpTableColumn`, `snmpTableColumnOid`, `snmpTableRow` en `snmpTableRowIndex`, zodat een dashboard de status van elke tunnel of het zendvermogen van elke radio kan tonen, en een metriekenmonitor kan groeperen op `snmpTableRow`.

### Het tabblad Wi-Fi

Een apparaat waarvan de walk een wifi-tabel bevat — access points, radio's of SSID's, zoals de wifi-leverancierssjablonen ze meebrengen — krijgt een pagina **Wi-Fi**. Die opent met de bereikbare access points (op een controller), de radio's die aan staan, de clients en de SSID's, en somt daarna elk access point op dat een controller beheert met zijn toestand, radio's en clients; elke radio met band, kanaal, frequentie, kanaalbreedte, zendvermogen, clients, ruisvloer en airtime; en elke SSID met zijn band en clients. Kolommen worden op hun rol gevonden, dus de tabellen van elke leverancier die hun kolommen markeren, worden op dezelfde manier getoond.

Leveranciers verdelen deze feiten verschillend, en de pagina zet ze weer bij elkaar:

- De frequentie wordt uit band en kanaal afgeleid met het 802.11-kanaalplan (2.4, 5 en 6 GHz). Een controller die de frequentie meldt waar zijn MIB kanaal zegt (die van Extreme), wordt andersom gelezen.
- Een radio die geen band meldt, wordt op zijn kanaal geplaatst: 1 tot 14 is 2.4 GHz, 32 tot 177 is 5 GHz, en een nummer dat alleen 6 GHz gebruikt (37, 53, 181…) is 6 GHz.
- UniFi meldt kanaal, zendvermogen en clients per SSID: een radio haalt ze uit de SSID's op zijn band.
- Aruba telt clients per radio: de clients van een access point zijn die van zijn radio's.
- Een interface die geen netwerk uitzendt (IQ Engine somt elke interface op, met N/A voor die) wordt niet als SSID getoond.
- Een netwerk dat een access point voor zichzelf draait, is geen SSID en wordt dus niet getoond of geteld: de draadloze meshverbinding van UniFi (`vwire-…`) en zijn netwerk om nieuwe UniFi-apparaten te adopteren (`element-…`), en de WDS- en meshservices van een Extreme-controller. Een verborgen SSID die je zelf hebt gemaakt, wordt getoond zoals elke andere.

Op een apparaat dat nog geen wifi meldt, noemt de pagina het sjabloon van zijn leverancier, herkend uit de laatste poll zoals automatisch toepassen het herkent, en past het toe met **Sjabloon toepassen**; de radio's verschijnen na de volgende poll.

### Ondersteunde wifi-leveranciers

Wat elke wifi-leverancier via SNMP meldt, en wat alleen zijn cloud heeft:

| Leverancier | Access points en controllers | Leverancierssjabloon | Gelezen via SNMP | Vereist de cloud-API van de leverancier (niet gebouwd) |
| --- | --- | --- | --- | --- |
| Cambium Networks | Enterprise-wifi-access points (cnPilot, XV, XE, XH) | Cambium Networks Enterprise Wi-Fi (cnPilot, XV, XE, XH) | Band, kanaal, breedte, zendvermogen, clients, ruisvloer, airtime en toestand van elke radio; SSID's; CPU, geheugen | Vlootoverzichten in cnMaestro |
| Ubiquiti UniFi | UniFi-access points (UAP, U6, U7, UK) | Ubiquiti UniFi Access Points | Band en airtime van elke radio; kanaal, clients en zendvermogen van elke SSID; CPU per kern, geheugen | Gegevens per client en overzichten per site in de UniFi Network-applicatie |
| HPE Aruba | Instant-clusters (AOS 8), via hun virtuele controller | HPE Aruba Instant (AOS 8) | Status, CPU en geheugen van elk access point; kanaal, zendvermogen, ruisvloer, benutting, clients en toestand van elke radio; SSID's met clients | — |
| HPE Aruba | Mobility Controllers (AOS 8) | HPE Aruba Mobility Controller (AOS 8) | Status van elk beheerd access point; band, kanaal, zendvermogen, benutting en clients van elke radio; SSID's met clients; CPU en geheugen van de controller | — |
| HPE Aruba | Access points op AOS 10, beheerd door Aruba Central | — | Bereikbaarheid (ping) | Radio's, SSID's en clients: de API van Aruba Central |
| Extreme Networks | IQ Engine-access points (HiveOS) | Extreme Networks IQ Engine (HiveOS) Access Points | Kanaal, zendvermogen en ruisvloer van elke radio; SSID's; CPU, geheugen, clients, temperatuur | Client- en vlootoverzichten in ExtremeCloud IQ |
| Extreme Networks | ExtremeCloud IQ Controller (voorheen Extreme Campus Controller) en ExtremeWireless-controllers | Extreme Networks Wireless Controller (XIQ-C, ExtremeWireless) | Toestand en clients van elk access point; band, kanaal, breedte, ruisvloer en bezette airtime van elke radio; WLAN's met clients | — |
| TP-Link | Omada-access points (EAP) | TP-Link Omada Access Points (EAP) | Het aantal clients, op firmware met de EAP-client-MIB van TP-Link | Radio's, kanalen en SSID's: de API van de Omada Controller |
| Juniper | Mist-access points | — | Bereikbaarheid (ping); access points die op- en neergaan, via de webhooks van Mist | Al het andere: de cloud-API van Mist |

De sjablonen worden herkend aan de `sysObjectID` en `sysDescr` van elk apparaat, dus automatisch toepassen, **Per apparaat de leverancier herkennen** van de bulkactie **Leverancierssjabloon toepassen** en de Wi-Fi-pagina kiezen ze zonder dat je het hoeft te zeggen, behalve dat van TP-Link, dat je zelf toepast. SNMP inschakelen, per leverancier:

- **Cambium**: in cnMaestro wordt SNMP per AP-groep ingesteld (Configuration → Wi-Fi Profiles → AP Groups → Management → SNMP), met een v2c-community of een v3-gebruiker. Voeg elk access point toe.
- **Ubiquiti UniFi**: schakel SNMP in in de UniFi Network-applicatie, die het instelt op de apparaten die ze beheert. Voeg elk access point toe.
- **HPE Aruba Instant**: schakel SNMP in voor het cluster en voeg het adres van de virtuele controller toe als één apparaat; die antwoordt voor elk access point.
- **HPE Aruba Mobility Controller**: voeg de controller toe; campus-access points antwoorden zelf niet op SNMP.
- **Extreme IQ Engine**: schakel SNMP in in het netwerkbeleid dat ExtremeCloud IQ naar de access points stuurt, en voeg elk access point toe.
- **Extreme Wireless Controller**: schakel SNMP in in de beheerinstellingen van de controller en voeg de controller toe.
- **TP-Link Omada**: schakel SNMP in voor de site in de Omada Controller (Network Config → SNMP), voeg de access points toe, en pas het sjabloon toe vanaf hun pagina Instellingen of met **Leverancierssjabloon toepassen**.
- **Juniper Mist**: Mist-access points antwoorden niet op SNMP. Voeg ze toe als apparaten met alleen ping voor de bereikbaarheid, en stuur de webhook `device-updowns` van Mist naar een [monitor voor inkomende verzoeken](/docs/monitor/incoming-request-monitor) om een access point dat offline gaat in een incident te veranderen.

De tabel van een controller bewaart tot 250 rijen: op een controller met meer dan 250 access points of radio's wordt de rest niet getoond, en de tabel meldt dat. Zijn aantallen access points en clients zijn gezondheids-OID's, dus die tellen alles.

### Transceivers

De SFP-, SFP+-, SFP28- en QSFP-optics in de poorten van een apparaat worden gelezen bij elke poll die interfaces walkt: er is niets in te schakelen en geen sjabloon toe te passen. Voor elke optic bewaart OneUptime:

- Wat hij is: leverancier, onderdeelnummer, serienummer, revisie, type en golflengte, zoals de optic ze meldt. Optics van derden (FS.com, FLEXOPTIX, Carritech en de rest) worden net zo gelezen als die van de switchleverancier zelf.
- Zijn metingen: temperatuur, voedingsspanning, laserbiasstroom, en zend- en ontvangstvermogen, uit zijn digitale optische monitoring (DOM, ook DDM genoemd). Een QSFP meldt vermogen en bias per lane.
- De eigen drempels van het apparaat: de lage en hoge waarschuwings- en alarmgrenzen die de switch voor elke meting meldt. Een optic wordt daaraan getoetst en aan niets anders; OneUptime verzint nooit eigen grenzen.
- Een maand ontvangstvermogen: het daggemiddelde van de zwakste lane over de laatste 30 dagen. Een vuile connector, een geknikte vezel of een optic die slijt, is hier weken zichtbaar voordat de verbinding wegvalt.

De pagina **Interfaces** van het apparaat opent met een kaart **Transceivers**: eerst de problemen, dan één rij per optic met zijn poort, wat hij is, een status in woorden en zijn metingen. Een meting voorbij een drempel wordt gekleurd en benoemd (**Alarm laag**, **Waarschuwing hoog**), en een kleine grafiek van het ontvangstvermogen van de maand staat naast de RX-waarde; de rij van een QSFP toont zijn slechtste lane. Klik op een rij voor elke lane tegen elke drempel, het verloop van het ontvangstvermogen met de beste dag, en de identiteit van de optic. Een apparaat dat geen optics meldt, met alleen koperpoorten of een agent die ze niet beschikbaar stelt, toont helemaal geen kaart.

| Status | Betekent |
| --- | --- |
| Gezond | Elke meting waarvoor het apparaat drempels heeft, valt erbinnen. |
| Waarschuwing | Een meting zit op of voorbij een waarschuwingsdrempel. |
| Alarm | Een meting zit op of voorbij een alarmdrempel, of het apparaat meldt signaalverlies of een zenderfout. |
| Niet gedetecteerd | De poort had een optic en meldt er geen meer, terwijl de poort nog ingeschakeld is. De pagina noemt nog wat er zat. |
| Geen drempels | De optic meldt metingen, maar het apparaat meldt geen grenzen om ze aan te toetsen. Waarschuw erop met **SNMP-transceiver-meetwaarde**. |
| Gedetecteerd | De optic meldt helemaal geen diagnostiek: gebruikelijk bij koper-SFP's en direct-attach-kabels. |
| Poort uitgeschakeld | De poort is dicht, dus de laser staat bewust uit: de metingen worden getoond maar nooit beoordeeld. |

De `sysObjectID` van het apparaat bepaalt waar de metingen vandaan komen: eerst de eigen tabel van de leverancier, waar die bevat wat de standaardtabel niet heeft, en ENTITY-SENSOR-MIB als terugvaloptie.

| Apparaten | Gelezen uit | Drempels |
| --- | --- | --- |
| Cisco | CISCO-ENTITY-SENSOR-MIB, aan poorten gekoppeld via ENTITY-MIB | Ja |
| Arista | ENTITY-SENSOR-MIB, met drempels uit ARISTA-ENTITY-SENSOR-MIB | Ja |
| Juniper | JUNIPER-DOM-MIB, met metingen per lane voor optics met meerdere lanes | Ja |
| HPE Comware en H3C | HH3C-TRANSCEIVER-INFO-MIB | Ja |
| HPE Aruba ProCurve / ArubaOS-Switch | HP-ICF-TRANSCEIVER-MIB | Ja |
| MikroTik RouterOS | MIKROTIK-MIB (`mtxrOpticalTable`), met vlaggen voor signaalverlies en zenderfout | Nee |
| Cambium Networks cnMatrix (4.5 en later) | CAMBIUM-NETWORKS-TRANSCEIVER-MIB | Nee |
| Brocade Fabric OS | FA-EXT-MIB (`swSfpStatTable`), gelezen als tekst: `-inf` betekent geen licht | Nee |
| Elk ander apparaat | ENTITY-SENSOR-MIB (RFC 3433), aan poorten gekoppeld via ENTITY-MIB | Nee |

De eerste poll leest alles. Latere polls lezen alleen wat verandert — de metingen, en de serienummers die een verwisselde optic verraden — en de rest (drempels, identiteit, welke optic in welke poort zit) wordt opnieuw gelezen als een optic wordt geplaatst, verwijderd of verwisseld, en minstens één keer per uur. Een apparaat zonder een van deze MIB's kost één verzoek per geprobeerde MIB. Het lezen heeft een eigen budget van 20 seconden, en een leesactie die een time-out krijgt of wordt afgebroken, houdt de laatste goede optics van het apparaat in plaats van ze als verdwenen te melden.

Een optic die ontbreekt in een ingeschakelde poort, verschijnt meteen als **Niet gedetecteerd** op de pagina, en telt voor waarschuwingen als ontbrekend na twee polls op rij, dus een agent die één keer leeg antwoordt, roept niemand op. Een optic die uit een dichte poort is getrokken, wordt gewoon vergeten, en een gedempte interface houdt haar optic op de pagina maar levert nooit een waarschuwing op.

Elke meting is ook een apparaatmetriek, één reeks per poort en lane, in de eenheden die de pagina toont: `oneuptime.monitor.snmp.transceiver.temperature` (°C), `oneuptime.monitor.snmp.transceiver.voltage` (V), `oneuptime.monitor.snmp.transceiver.bias.current` (mA), `oneuptime.monitor.snmp.transceiver.tx.power` en `oneuptime.monitor.snmp.transceiver.rx.power` (dBm), met de attributen `interfaceName`, `interfaceIndex` en `lane`. Een dashboard kan het licht van een verbinding over maanden tonen, en een metriekenmonitor kan erop waarschuwen.

Een onderzoek door OneUptime AI van een incident of waarschuwing van een netwerkapparaat-monitor begint bij de optics van de betrokken poorten: nog gedetecteerd of niet, elke meting tegen de drempels van het apparaat, en het ontvangstvermogen van de afgelopen weken. De AI kan ook de optics van elk apparaat lezen als je ernaar vraagt.

### Apparaatidentiteit

Na de eerste geslaagde walk leest OneUptime de SNMPv2-systeemgroep en, waar het apparaat dat ondersteunt, ENTITY-MIB, en vult het apparaatrecord in: systeemnaam, beschrijving, locatie, contact, uptime, leverancier, model, serienummer en firmwareversie. Op FortiGate-, Juniper-, MikroTik- en Sophos-apparaten leest één extra verzoek wat ENTITY-MIB leeg laat uit de eigen MIB van de leverancier. De enterprise-OID van de leverancier (`sysObjectID`) is de vingerafdruk van het apparaat: ze noemt de leverancier en kiest het bijbehorende leverancierssjabloon. Dezelfde gegevens verschijnen in de [inventaris](/docs/inventory/cmdb-sync#assetattributen-van-netwerkapparaten) naast al je andere assets.

Een apparaat met alleen ping houdt de naam en het adres die jij, of een discovery-scan, het gaf. Wat zijn eigen poll niet heeft gelezen, haalt het uit discovery:

- De systeemnaam, beschrijving, `sysObjectID`, locatie, contactpersoon, het model, serienummer, de firmware en softwareversie die de laatste [discovery-scan](#apparaten-ontdekken-met-een-netwerkscan) van zijn adres via SNMP las, en de reverse-DNS- en NetBIOS-namen die die vond.
- Zijn MAC-adres, uit de ARP-tabel van een doorlopen router in zijn site, of anders van de eerste Ethernet-poort die die scan las.
- Voor een apparaat dat op een DNS-naam wordt gepold, het adres waarnaar zijn sonde die naam heeft omgezet.

Deze worden naast de eigen velden van het apparaat bewaard, nooit erin geschreven, en elke scan, router-walk of poll die er een opnieuw leest, werkt die bij. Een scan leest het MAC-adres, model, serienummer, de firmware en softwareversie van een host met een paar extra verzoeken na zijn systeemgroep, maximaal vijf seconden per host. Een host die daar niet meer op antwoordt, telt nog steeds als een host die heeft geantwoord, en wat de scan niet kon lezen, behoudt zijn laatste waarde. Het overzicht van het apparaat en zijn item in de inventaris tonen welke scan, router of sonde elke waarde las, en wanneer. Een waarde die je op het apparaat hebt opgeslagen, wordt nooit vervangen. Als een scan een andere machine op het adres van het apparaat vindt, zoals een DHCP-lease die is verschoven, meldt het overzicht dat, en wordt niets gebruikt van wat die scan daar las. De kolom **Vendor / Model** van de lijst **Apparaten** toont de fabrikant die de gegevens van het apparaat opleveren, en het filter **Leverancier** van de lijst en de sortering van de kolom vinden elk apparaat op de fabrikant die de kolom toont, of die nu op het apparaat is opgeslagen, door zijn poll of een scan is gelezen, of door zijn netwerkcontroller of de lijst met gedetecteerde apparaten wordt genoemd.

Een Meraki-switch, -access point of -appliance levert over SNMP geen serienummer of firmware: rechtstreeks gepold antwoordt het apparaat op de systeemgroep en de interfacetabellen, die zijn model en zijn MAC-adres geven, en verder niets. Wanneer een [Meraki-koppeling](/docs/monitor/network-traffic#cisco-meraki-zonder-netflow) zijn organisatie leest, neemt het apparaat die, en alles wat zijn poll verder leeg laat, over uit het Meraki-dashboard, en zijn kaart **Inventaris** noemt de koppeling in een rij **Meraki**.

Om een apparaat nu opnieuw te lezen, klik je op **Vernieuwen** op zijn kaart **Inventaris**. Zijn sonde pollt het binnen een minuut, en zijn Meraki-koppeling leest de organisatie opnieuw. De kaart zegt wanneer de nieuwe leesbeurt binnen is, of dat de sonde het apparaat niet kon bereiken. **Vernieuwen** is er voor wie netwerkapparaten mag bewerken, bij een apparaat dat een sonde pollt of dat een Meraki-koppeling beschrijft. Zodra de nieuwe leesbeurt binnen is, tonen de status van het apparaat en zijn kaart **Apparaatgegevens** hem ook. Is drie minuten later alleen het Meraki-dashboard nog steeds niet gelezen, dan zegt de kaart dat, met een link naar de Meraki-koppeling op de pagina **Verkeer** van het netwerk, waarvan de rij zegt waarom.

## Apparaten ontdekken met een netwerkscan

In plaats van apparaten een voor een toe te voegen, scan je een adresbereik vanaf een sonde en importeer je wat antwoordt.

```mermaid title="Van een scan naar gepolde apparaten"
flowchart TB
    Scan["Discovery-scan<br/>op een sonde"]
    Ping["Elk adres in het<br/>bereik pingen"]
    Check{"Scanmethode?"}
    Read["Naam en leverancier van<br/>elke host via SNMP lezen"]
    Found["Gevonden hosts"]
    Review["Review Results:<br/>kiezen en importeren"]
    Rules["Auto-importregels:<br/>importeren vanzelf"]
    Devices["Apparaten, gepolld door<br/>de sonde van de scan"]
    Scan --> Ping
    Ping --> Check
    Check -->|"SNMP"| Read
    Check -->|"ICMP"| Found
    Read --> Found
    Found --> Review
    Found --> Rules
    Review --> Devices
    Rules --> Devices
```

:::steps
### Detectie openen
Ga naar **Netwerk → Detectie** en klik op **Scan starten**. **Discover Devices** op het Netwerk-**Overzicht** opent hetzelfde formulier.

### Zeggen wat er gescand moet worden
Typ het bereik in **Scandoel**, controleer de **Sonde** en kies de **Scanmethode**: **ICMP (ping)**, waarmee een nieuwe scan begint, of **SNMP**.

### Inloggegevens toevoegen om te proberen
Alleen een SNMP-scan vraagt om inloggegevens: kies je **SNMP**, dan komt de stap **SNMP-inloggegevens** erbij, met de sets inloggegevens die geprobeerd moeten worden. Een [ICMP-scan](#icmp-scans) heeft geen tweede stap, en **Scan starten** staat op de eerste pagina.

### De scan starten
Klik op **Scan starten**. De sonde scant het bereik en meldt hoeveel hosts ze heeft gescand en hoeveel er antwoordden: hoeveel er op SNMP antwoordden, of, bij een ICMP-scan, hoeveel er op ping antwoordden. Wil je het bereik later opnieuw scannen, klik dan bij de scan op **Opnieuw uitvoeren**.

### Importeren wat er gevonden is
Klik op **Resultaten bekijken** bij de scan, kies de hosts om te importeren en klik op **Volgende**. Kies hoe vaak ze worden gecontroleerd en of elk een monitor krijgt, en importeer ze dan; zie [Importeren wat een scan heeft gevonden](#importeren-wat-een-scan-heeft-gevonden).
:::

| Veld | Beschrijving | Verplicht |
| --- | --- | --- |
| Scandoel | De adressen om te scannen, in [CIDR- of octetbereiknotatie](#notatie-van-het-scandoel). | Ja |
| Sonde | De sonde die de scan uitvoert. Ze moet het bereik rechtstreeks bereiken. Op OneUptime Cloud moet het een eigen sonde zijn: de sondes van OneUptime op internet voeren geen scans uit. Een project met precies één eigen sonde begint met die sonde. Een project zonder eigen sonde ziet dat, met **Een sonde toevoegen** naast het veld. | Ja |
| Scanmethode | **ICMP (ping)** pingt elk adres in het bereik en toont wat antwoordt, zonder inloggegevens: een [ICMP-scan](#icmp-scans). **SNMP** pingt ook en vraagt daarna elke host die antwoordt om zijn naam en leverancier. Een nieuwe scan begint met **ICMP (ping)**; **Bewerken** wijzigt dit later, en de scan wordt opnieuw uitgevoerd. | Ja |
| Te proberen inloggegevens | De tweede stap van een SNMP-scan: de sets inloggegevens om te proberen, op volgorde. Elke host wordt met elke set gevraagd tot er één antwoordt, dus voeg één set toe per groep apparaten die een versie en community of v3-gebruiker delen. **Meer inloggegevens toevoegen** voegt er een toe. | Als de methode SNMP is |

Ingeklapt onder **Meer velden** in de eerste stap, voor de scans die ze nodig hebben:

| Veld | Beschrijving | Standaard |
| --- | --- | --- |
| Naam | Waar de scan voor is, zodat je hem van andere scans kunt onderscheiden. De lijst toont het scandoel als dit leeg is. | Leeg |
| Windows-namen opzoeken (NetBIOS) | Vraagt elke host zonder SNMP-systeemnaam om zijn NetBIOS-naam, zijn Windows-computernaam, via UDP 137. Die naam gaat voor de reverse-DNS-naam van de host. Alleen privéadressen en eigen sondes; zie [Hoe ontdekte apparaten hun naam krijgen](#hoe-ontdekte-apparaten-hun-naam-krijgen). | Aan |
| Apparaten een naam geven op basis van de korte hostnaam | Geeft geïmporteerde apparaten de naam van het eerste deel van een volledig gekwalificeerde hostnaam: `core-sw-01` in plaats van `core-sw-01.corp.example.com`. | Uit |
| Deze scan herhalen | Voert de scan opnieuw uit met een interval, het **Interval voor opnieuw scannen (minuten)**, van minstens 15 minuten, om discovery gaande te houden; zie [auto-importregels](#automatisch-importeren-met-auto-importregels). Hosts die een herhaalde scan vindt, wachten op je beoordeling tenzij een auto-importregel erop past. Uitgeschakeld toont de scan **Op aanvraag** en draait hij opnieuw wanneer je op **Opnieuw uitvoeren** klikt. | Uit |

### Notatie van het scandoel

Het scandoel accepteert twee notaties, allebei alleen IPv4. CIDR is één aaneengesloten subnet:

```text
192.168.1.0/24
10.0.5.0/28
```

Het netwerk- en het broadcastadres worden overgeslagen, dus een `/24` scant 254 hosts. `/31` en `/32` hebben geen netwerk- of broadcastadres om over te slaan, dus elk adres daarin wordt gescand.

In een octetbereik mag elk van de vier octetten een inclusief bereik `low-high` zijn in plaats van één getal:

```text
10.16-22.0-255.51-66
10.48-50.0-255.51-66
192.168.1.10-40
10.0.0.5
```

Elk adres in het resultaat wordt gescand, en geen enkel wordt als netwerk- of broadcastadres behandeld, omdat er geen prefixlengte is om dat uit af te leiden: `10.0.0.0-255` omvat `10.0.0.0` en `10.0.0.255`.

- Elk octet is een getal van 0 tot 255, of een bereik waarvan de ondergrens eerst komt. `10.22-16.0.1` wordt geweigerd als omgekeerd bereik in plaats van stilletjes niets te scannen.
- Een los adres (`10.0.0.5`) scant precies die host.
- Eén scan omvat maximaal 32.768 adressen. Een groter doel wordt geweigerd bij het opslaan van de scan: splits het in meerdere scans, of versmal de bereiken.

Doelen worden gecontroleerd bij het opslaan van de scan, dus een typefout verschijnt op het formulier in plaats van minuten later als mislukte scan.

Octetbereiken bestaan voor netwerken die niet de vorm van CIDR-blokken hebben. `10.16-22.0-255.51-66` scant `.51` tot `.66` in elke `/24` van `10.16` tot `10.22`: 28.672 adressen. In CIDR geschreven kost dat 1.792 scans, en het kleinste CIDR-blok dat het bevat (`10.16.0.0/13`) is 512k adressen, waarvan 95% het aftasten niet waard is.

### Wat een scan importeert

Elke host die een scan vindt, wordt geïmporteerd als door een sonde gepold apparaat, met de sonde van de scan toegewezen en pollen aan, zodat het vanaf zijn eerste poll een status heeft. Wat tussen hosts verschilt, is wat ze meebrengen:

- Hosts die op SNMP antwoordden, worden geïmporteerd met het adres dat antwoordde als hostnaam, de naam zoals hieronder gekozen, en de inloggegevens die antwoordden, dus een v3-scan importeert apparaten die klaar zijn voor een v3-walk en meteen interfaces en inventaris beginnen te verzamelen.
- Hosts die op ping antwoordden maar niet op SNMP — elke host die een [ICMP-scan](#icmp-scans) vindt, en de hosts die een SNMP-scan niet kon identificeren — worden zonder inloggegevens geïmporteerd. De sonde pingt ze volgens hun schema; voeg later inloggegevens toe, op het apparaat of als profiel erop of op zijn locatie, en dezelfde sonde begint ze ook te walken.

Een host die al als apparaat geregistreerd is, is gemarkeerd als **Al toegevoegd** en wordt nooit twee keer geïmporteerd. Een host wordt gekoppeld aan het apparaat dat de sonde van de scan kent: een apparaat dat ze pollt, en anders het enige met dat adres op een locatie waar ze apparaten pollt of de standaardsonde is. Elk filiaal kan zijn eigen `10.0.0.5` hebben, dus door het apparaat van een andere locatie met hetzelfde adres toont een host geen **Al toegevoegd**. Een sonde die niets pollt en van geen enkele locatie de standaardsonde is, koppelt hem aan het enige apparaat in het project met dat adres. Hebben meerdere apparaten dat adres, dan zegt de rij van de host welk apparaat het is en waarom, of waarom de sonde ze niet uit elkaar kan houden, met links naar de apparaten. Kan de sonde niet zien welk van twee apparaten met dat adres ze heeft gevonden, dan toont de host **Al toegevoegd** en kan hij niet worden geselecteerd: geef het juiste apparaat zijn monitor vanaf de eigen pagina van dat apparaat. Pollen geeft elk geïmporteerd apparaat een status; om te horen wanneer er een uitvalt, geef je het een monitor: kies **Een monitor per apparaat** bij het importeren, of laat een [waarschuwingsbeleid](#waarschuwingsbeleid) er een geven aan elk apparaat dat het dekt. Een geregistreerde host die al een monitor heeft, toont in plaats daarvan **Al gemonitord**, met een link naar die monitor. Een host zonder monitor kun je opnieuw selecteren om hem er een te geven: de import geeft het apparaat de monitor van het sjabloon en verandert er verder niets aan.

Als de hosts die je importeert SNMP-hosts bevatten, biedt de stap **Bewaking** van de import de schakelaar **Leverancierssjabloon van elke SNMP-host toepassen bij de eerste poll (aanbevolen)** aan, standaard aan: elk geïmporteerd SNMP-apparaat krijgt het [leverancierssjabloon](#gezondheidssjablonen-van-leveranciers) voor wat zijn eerste walk meldt, zijn gezondheids-OID's en SNMP-tabellen, net als apparaten die een auto-importregel binnenbrengt. Een apparaat waarvan de leverancier geen sjabloon heeft, blijft zoals het is. Zet de schakelaar uit voor een batch die zonder moet beginnen.

### Importeren wat een scan heeft gevonden

**Resultaten bekijken** opent de hosts van de scan, de tot nu toe gevonden als hij nog loopt, in een dialoogvenster dat ze in drie stappen importeert:

1. De stap **Apparaten kiezen** toont elke host onder de naam die zijn apparaat krijgt, met zijn adres en leverancier; alle nog niet toegevoegde hosts zijn eerst geselecteerd, en een al toegevoegde host zonder monitor kun je ook selecteren om hem er een te geven: hij toont dan **Krijgt een monitor**. Zoek op naam, DNS-naam, adres of leverancier, of typ een subnet (`10.48.11.0/24`) of een octetbereik (`10.48.11-12.0-255`) om de hosts daarin te tonen. **Antwoord** (**SNMP** of **Geen SNMP**) en **Naam** (**Met naam** of **Alleen adres**) beperken de lijst verder. Het selectievakje boven de lijst selecteert of wist alle getoonde hosts, op alle pagina's, en alleen de geselecteerde hosts die de lijst toont worden geïmporteerd.
2. De stap **Bewaking** vraagt met **Controleer elke** hoe vaak de sonde van de scan de apparaten controleert, wat het **Polling Interval (Minutes)** van elk apparaat wordt, en wie het hoort als er een uitvalt. **Alleen status** importeert ze met een status en zonder monitor. **Een monitor per apparaat** geeft elk een monitor uit het sjabloon dat je kiest bij **Monitorsjabloon**: de monitor van een netwerkapparaatsjabloon leest de bevragingen van het apparaat, die van een Ping-, IP-, poort- of NTP-sjabloon controleert het eigen adres van het apparaat vanaf de sonde van de scan, volgens het schema van het sjabloon, en die van een Website-, API- of SSL-certificaatsjabloon controleert op dezelfde manier de URL van het sjabloon, met het adres van elk apparaat als host en het protocol, de poort, het pad en de querystring zoals ze erin staan. Sjablonen van andere soorten kunnen geen apparaat controleren en worden niet getoond; **Sjablonen beheren** opent je sjablonen in een nieuw tabblad, en een sjabloon dat je daar toevoegt, staat in de lijst als je terugkomt. Vóór de import toont de stap wat elke controle van het sjabloon oplevert: een incident, een waarschuwing of alleen de status van de monitor. De controles van een netwerkapparaatsjabloon die een SNMP-walk lezen, staan onder **Alleen SNMP-apparaten**, omdat hosts die alleen op ping antwoordden, worden gepingd, maar niet gewalkt, tot ze SNMP-inloggegevens hebben; als alle hosts alleen op ping antwoordden, passen die controles in één regel. Het sjabloon **Network device alert pack (recommended)** wordt als eerste aangeboden, en een project dat het nog niet heeft, krijgt het bij de import. De samenvatting naast de keuzes zegt wat de import zal maken, ook hoeveel apparaten je abonnement niet meer kan bewaken, en telt de al toegevoegde apparaten die een monitor krijgen apart van de nieuwe.
3. De stap **Importeren** telt apparaten en monitors apart, naarmate elk wordt gemaakt, al aanwezig blijkt of mislukt. Aan het eind linkt hij naar wat hij maakte en toont hij, onder de reden, elke host die hij niet importeerde en elk apparaat dat hij zonder zijn monitor importeerde. Een nieuwe poging probeert alleen de mislukte hosts opnieuw en maakt nooit iets dubbel. **Import stoppen** stopt na de host die nu wordt geïmporteerd en behoudt wat al gemaakt is.

De import draait op de server en handelt namens jou: elk apparaat en elke monitor wordt gemaakt met jouw rechten, en wat je niet mag maken, staat in de lijst met de reden. Je kunt het dialoogvenster op elk moment sluiten: de rij van de scan toont hoe ver de import is, en **Voortgang bekijken** opent hem weer. **Meer apparaten importeren** begint opnieuw met de hosts die over zijn. Eén import neemt tot 5.000 hosts; importeer een grotere scan in delen, per subnet of naar wat de hosts beantwoordden. De imports van een project draaien één voor één: een import die wordt gevraagd terwijl een andere draait, wacht daarop.

### Een scan opnieuw uitvoeren

Een scan is na zijn eerste uitvoering niet op. Wil je hetzelfde bereik opnieuw scannen, bijvoorbeeld nadat er nieuwe apparaten zijn geïnstalleerd, klik dan in de rij van de scan, onder wanneer hij voor het laatst draaide, op **Opnieuw uitvoeren**. Dezelfde scan draait opnieuw met zijn eigen doel, sonde, scanmethode en inloggegevens, dus er ontstaat geen tweede scan: zijn rij toont **In de wachtrij**, dan **Bezig met scannen**, en de resultaten van de nieuwe uitvoering vervangen de vorige zodra ze binnenkomen. Apparaten die je al hebt geïmporteerd, blijven zoals ze zijn. Een scan die zich niet herhaalt, toont **Op aanvraag** in de lijst en draait wanneer je op **Opnieuw uitvoeren** klikt.

**Opnieuw uitvoeren** verschijnt zodra een uitvoering is afgelopen, voltooid of mislukt: zolang een scan in de wachtrij staat of bezig is, neemt zijn voortgang de plaats van de knop in, en een tweede uitvoering wordt geweigerd. Een uitvoering wordt ook geweigerd zolang de sonde van de scan niet met OneUptime is verbonden, zodat de scan zijn laatste resultaten houdt; start de sonde, of kies een andere sonde via **Bewerken**. Een scan die zich herhaalt, houdt zijn planning: hij herhaalt zich even vaak als voorheen, en zijn volgende uitvoering telt vanaf het einde van deze. Een scan uitvoeren vraagt de toestemming om detectiescans te bewerken; zijn rij noemt wie hem het laatst heeft uitgevoerd, en de auditlogboeken leggen elke uitvoering vast als die van die persoon. Een API-sleutel met die toestemming kan ook een scan uitvoeren, met `POST /api/network-device-discovery-scan/<scan ID>/run`.

### Hoe ontdekte apparaten hun naam krijgen

Een ontdekte host krijgt de eerste van deze namen die hij heeft:

1. Zijn SNMP-systeemnaam (`sysName`), de naam die het apparaat voor zichzelf meldt. Een plaatshouder zoals `localhost`, of een IP-adres, telt niet.
2. Zijn NetBIOS-naam, de computernaam die een Windows- of Samba-host voor zichzelf meldt, als de scan **Windows-namen opzoeken (NetBIOS)** aan heeft. Die behoudt de hoofdletters zoals de host ze meldt: `WB0024KDS03`.
3. Zijn reverse-DNS-naam, het PTR-record dat de sonde na de scan opzoekt.
4. Zijn IP-adres.

De eigen namen van het apparaat komen eerst omdat het de namen zijn die zijn eigenaren gebruiken: een Windows-host die `WB0024KDS03` heet, houdt die naam ook als zijn reverse-zone hem `wb-0024-kds03.wbhq.com` noemt. De reverse-DNS-naam blijft ook bewaard: **Resultaten bekijken** toont hem naast het adres, en het apparaat bewaart hem als zijn **DNS-naam**. NetBIOS kort een computernaam in tot 15 tekens, dus een NetBIOS-naam die het begin is van een langere reverse-DNS-naam (`WB-0024-KITCHEN` voor `wb-0024-kitchen-display-03.wbhq.com`) wijkt voor de reverse-DNS-naam.

**Resultaten bekijken** toont de naam die een apparaat krijgt, en het krijgt dezelfde naam of je het daar importeert of een [auto-importregel](#automatisch-importeren-met-auto-importregels) dat doet. De hostnaam van het apparaat is altijd zijn IP-adres. Zolang de naam van een apparaat nog de naam is die discovery het gaf, toont het overzicht waar de naam vandaan kwam als **Naambron**.

**Apparaten een naam geven op basis van de korte hostnaam** kort een volledig gekwalificeerde naam in tot zijn eerste label: `core-sw-01.corp.example.com` wordt geïmporteerd als `core-sw-01`. Het geldt voor een reverse-DNS-naam en voor een `sysName` die een volledig gekwalificeerde hostnaam is; al het andere (`Core Switch`, `ubuntu-22.04`, een IP-adres) blijft zoals het is. Het verandert alleen hoe apparaten heten, dus er is geen nieuwe scan nodig: **Resultaten bekijken** en auto-importregels gebruiken het de volgende keer dat ze een host een naam geven, en al geïmporteerde apparaten houden hun naam.

Een apparaat dat is geïmporteerd van een host met een reverse-DNS-naam, bewaart de volledige naam als zijn **DNS-naam**, of de scan nu korte namen gebruikt of niet. Die wordt getoond op het overzicht van het apparaat, de zoekfunctie van de lijst **Apparaten** vindt hem, en locatietoewijzingsregels toetsen hostnaampatronen eraan, zodat een regel `*.store-0660.corp.example.com` een apparaat waarvan de naam zijn domein kwijt is, blijft plaatsen. Een NetBIOS-naam wordt nooit als DNS Name opgeslagen: de host meldt hem over zichzelf, en het is geen DNS-record.

> [!WARNING]
> Label- en eigenaarsregels toetsen aan de naam van het apparaat. Een patroon dat voor DNS-namen (`*.wbhq.com`) of volledige namen (`*.corp.example.com`) is geschreven, past niet op een apparaat dat naar zijn eigen naam of zijn korte naam heet. Locatietoewijzingsregels proberen ook de DNS Name, dus die blijven passen.

Om apparaten die je al hebt geïmporteerd in te korten, selecteer je ze in de lijst **Apparaten** en gebruik je **Shorten Names to Hostname**. De bevestiging toont hoeveel apparaten worden hernoemd, met voorbeelden. Een apparaat zonder DNS Name bewaart zijn volledige naam als DNS Name, tenzij die naam ook zijn SNMP-systeemnaam is of lang genoeg is om bij het importeren te zijn ingekort. Een apparaat wordt overgeslagen als een ander apparaat zijn korte naam al heeft, als twee geselecteerde apparaten dezelfde korte naam zouden krijgen, of als zijn naam is veranderd nadat je het selecteerde. Locatietoewijzingsregels worden opnieuw uitgevoerd voor elk hernoemd apparaat; label- en eigenaarsregels niet, dus gebruik [Run Now](/docs/configuration/run-rules-now) op een regel die apparaatnamen toetst. Bestaande Ping-monitors houden hun naam, en metriekreeksen die met de apparaatnaam zijn gelabeld, beginnen een nieuwe reeks onder de nieuwe naam.

:::details NetBIOS-namen: hoe het opzoeken werkt
Windows- en Samba-hosts hebben vaak geen SNMP-agent, dus zonder dit worden ze getoond met een reverse-DNS-naam die hun eigenaren misschien niet gebruiken, of met hun adres. Met **Windows-namen opzoeken (NetBIOS)** aan vraagt de sonde na de scan elke host zonder SNMP-systeemnaam om zijn NetBIOS-naam, met een NBSTAT-query naar UDP 137, hosts zonder reverse-DNS-naam eerst. De optie staat aan voor nieuwe scans en uit voor scans die zijn gemaakt voordat ze bestond; haar aan- of uitzetten behoudt de resultaten van de scan en werkt vanaf de volgende keer dat de scan draait. Het is naar beste vermogen:

- Alleen hosts op privéadressen (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`) en carrier-grade-NAT-adressen (`100.64.0.0/10`) worden gevraagd. Openbare adressen nooit.
- Globale sondes sturen de query's nooit, wat de scan ook zegt. Voer de scan uit vanaf een [eigen sonde](/docs/probe/custom-probe) binnen het netwerk, en sta UDP 137 toe vanaf de sonde en de antwoorden terug.
- De naam behoudt de hoofdletters zoals de host ze meldt (`FILESRV01`), en wordt alleen gebruikt als hij 1 tot 15 tekens lang is, een geldig hostnaamlabel is en een letter bevat.
- Het opzoeken vraagt maximaal 2.000 hosts per scan en voegt tot ongeveer een minuut toe aan het einde van de scan. Een eigen sonde kan het aantal hosts verhogen met `PROBE_DISCOVERY_NETBIOS_MAX_HOSTS`. Als de limiet of de tijdslimiet het eerder stopt, zegt het statusbericht van de scan hoeveel hosts niet zijn gevraagd, en een host die niet antwoordt, houdt zijn reverse-DNS-naam, of zijn adres, als naam.
- NBSTAT-query's naar veel hosts kunnen regels voor inbraakdetectie laten afgaan. Zet de optie uit bij scans van netwerken waar dat ertoe doet, of laat het je beveiligingsteam vooraf weten.
:::

:::details Als een host geen naam heeft
Een host die in **Resultaten bekijken** met zijn adres wordt getoond, toont **Geen naam gevonden** en een (i) ernaast. Beweeg de muis over de (i) of geef hem focus om te zien wat elke manier om hem een naam te geven opleverde:

- SNMP: de scan controleerde SNMP niet, de host antwoordde niet, of antwoordde zonder systeemnaam of met een naam die geen naam kan zijn, zoals `localhost` of een IP-adres.
- NetBIOS: de optie staat uit voor de scan, de scan draaide op een globale sonde, het adres werd niet gevraagd (een openbaar adres, of de host- of tijdslimiet was bereikt), of de host antwoordde niet op UDP 137.
- Reverse DNS: de DNS-server van de sonde heeft geen PTR-record voor het adres, gaf er een terug dat geen geldige hostnaam is, antwoordde niet op tijd, faalde (SERVFAIL), weigerde de query of was onbereikbaar; of het adres is nooit opgezocht, omdat de scan geen tijd meer had voor het opzoeken van namen of de DNS-server helemaal niet antwoordde.

De sonde zoekt namen op via haar eigen DNS-servers, die in `/etc/resolv.conf` waar ze draait: die van de host bij de meegeleverde Docker Compose-sondes, de DNS van het cluster bij een sonde in Kubernetes. Dat zijn misschien niet de servers die je werkplek vraagt, dus als een host waarvan je weet dat hij een PTR-record heeft er geen toont, voer dan `oneuptime lookup <address>` uit [in de container of pod van de sonde](/docs/probe/custom-probe#testen-vanuit-de-sonde) om te zien wat elk van haar DNS-servers antwoordt. Een opzoeking die een time-out krijgt of mislukt, wordt één keer opnieuw geprobeerd zolang de tijd van de scan voor het opzoeken van namen duurt, waarbij elke ingestelde nameserver om de beurt wordt gevraagd (tot drie), en alleen het "geen PTR-record" van de eerste nameserver is definitief. Als opzoekingen blijven mislukken, zegt het statusbericht van de scan voor hoeveel hosts, en een nieuwe scan probeert het opnieuw. Namen in `/etc/hosts` van de sonde worden gebruikt voordat DNS wordt gevraagd.
:::

:::details Betere namen die later gevonden worden
Een scan vindt niet altijd de eerste keer de beste naam van een host. De deelresultaten die een lopende scan uploadt, hebben geen namen, omdat reverse-DNS- en NetBIOS-namen één keer worden opgezocht, na de scan, dus een host die daaruit wordt geïmporteerd — door een auto-importregel, of vanuit **Resultaten bekijken** terwijl de scan nog loopt — krijgt eerst de naam van zijn IP-adres. Een NetBIOS-antwoord kan verloren gaan, en een host kan een SNMP-agent krijgen nadat hij is geïmporteerd.

Daarom onthoudt een apparaat dat door discovery een naam kreeg, waar die naam vandaan kwam. Als een voltooide scan van zijn adres een betere naam vindt — zijn SNMP-systeemnaam of NetBIOS-naam in plaats van zijn reverse-DNS-naam, welke naam dan ook in plaats van zijn IP-adres —, wordt het apparaat hernoemd naar de naam die een import het nu zou geven, en wordt zijn DNS Name ingevuld als het er geen heeft. Als een ander apparaat die naam al heeft, krijgt het apparaat de naam met zijn adres tussen haakjes (`FILESRV01 (10.0.0.5)`), en als die ook bezet is, houdt het zijn naam. Een scan wijzigt alleen het apparaat dat zijn sonde op dat adres kent, het apparaat waardoor een host **Al toegevoegd** toont: het apparaat van een andere locatie met hetzelfde adres houdt zijn naam en zijn gegevens, en als de sonde niet kan zeggen welk van meerdere apparaten ze heeft gevonden, wordt er geen gewijzigd.

Een naam wordt alleen verbeterd: een apparaat houdt zijn naam als zijn DNS-record verandert, of als een latere scan geen NetBIOS-antwoord krijgt. Een apparaat met een DNS-naam wordt alleen hernoemd door een scan die diezelfde DNS-naam op zijn adres vindt, dus als het adres nu bij een andere machine hoort (een DHCP-lease die is verschoven, bijvoorbeeld), neemt het apparaat de naam van die machine niet over. Een apparaat dat jij hebt hernoemd — op zijn pagina Instellingen, via de API of met **Shorten Names to Hostname** — wordt nooit door een scan hernoemd, en een apparaat dat een [naamgevingsregel](#apparaten-een-naam-geven-volgens-je-naamgevingsconventie) een naam gaf evenmin. Apparaten die zijn geïmporteerd voordat discovery bijhield waar namen vandaan kwamen, houden hun naam, behalve een apparaat dat een nog lopende scan op zijn IP-adres importeerde; dat wordt hernoemd als die scan voltooid is.
:::

### Apparaten een naam geven volgens je naamgevingsconventie

Als je apparaten een naamgevingsconventie volgen die je zelf hebt bedacht — `UN1216MNUPLR01` is de menuspeler van vestiging 1216 —, leg die dan vast als **naamgevingsregels** onder **Netwerk → Regels → Naamgevingsregels**, en discovery geeft apparaten een naam volgens die conventie in plaats van volgens wat de scan vindt. Een regel zegt welke apparaten (een IP-bereik, de ontdekte naam, het MAC-adres, de leverancier en de locatie, met dezelfde voorwaarden als elke netwerkregel) en hoe ze heten: een **naampatroon**, tekst waarin de delen die per apparaat verschillen tussen accolades staan.

| Plaatshouder | Wordt vervangen door | Voorbeeld |
| --- | --- | --- |
| `{site.code}` | De **Locatiecode** van de locatie van het apparaat (stel die in bij de instellingen van de locatie) | `1216` |
| `{site}` | De naam van de locatie van het apparaat | `Unit 1216` |
| `{discoveredName}` | De naam die discovery vond, zoals hierboven beschreven | `dmb-5` |
| `{ip}`, `{ip.1}` … `{ip.4}` | Het IP-adres, of een van zijn vier delen | `51` |
| `{mac}` | Het MAC-adres, 12 cijfers en letters | `00050BB07FFC` |
| `{vendor}` | Wie het apparaat heeft gemaakt | `SICOM Systems` |
| `{lookup}` | De waarde die de opzoektabel van de regel aan het apparaat geeft | `MNUPLR01` |
| `{n}`, `{nn}`, `{nnn}` | Het laagste nummer dat de naam uniek maakt: `1`, `01`, `001` | `01` |

Een plaatshouder kan worden gevolgd door filters, de een na de ander: `upper`, `lower`, `first:N`, `last:N`, `digits` en `nospaces`. `{vendor|first:3|upper}` is `SIC`, en `{site|digits}` is `1216` voor een locatie die "Unit 1216" heet. Het regelformulier biedt elke plaatshouder aan als knop en geeft een voorbeeldapparaat een naam terwijl je typt.

Sommige conventies zijn eerder een tabel dan een formule: in het subnet van elke vestiging is het apparaat op `.51` de menuspeler `MNUPLR01`, en dat op `.151` het linkerscherm `MNUSCR01`. Open **Opzoektabel** in de stap **Naam** van de regel, kies wat de sleutel van de tabel is — het laatste deel van het IP-adres, het IP-adres, het MAC-adres of de ontdekte naam — en typ de rijen, plak twee kolommen uit een spreadsheet of importeer een CSV-bestand (**CSV exporteren** slaat de tabel weer als bestand op). Dan geeft `UN{site.code}{lookup}` met één regel de menuborden van elke vestiging een naam.

Regels worden vanaf de bovenkant van de lijst geprobeerd, en je sleept ze om de volgorde te veranderen. De eerste ingeschakelde regel waaraan een apparaat voldoet, en die elke waarde heeft die zijn patroon nodig heeft, geeft het een naam. Een apparaat dat een regel geen naam kan geven — zijn locatie heeft geen code, zijn adres heeft geen rij in de opzoektabel — wordt aan de volgende regel overgelaten. Apparaatnamen zijn uniek binnen een project, dus een patroon met een nummer neemt het laagste nummer dat nog vrij is — `UN{site.code}DRTPLR{nn}` telt in elke vestiging vanaf `01` — en een patroon zonder nummer waarvan een ander apparaat de naam al heeft, laat het apparaat zijn ontdekte naam houden.

Regels geven een apparaat een naam wanneer het wordt geïmporteerd: vanuit **Resultaten bekijken**, vanuit **Gedetecteerde apparaten** met **Toevoegen aan bewaking**, en door auto-importregels. **Resultaten bekijken** toont onder elke host de naam waaronder het apparaat wordt gemaakt — **Krijgt de naam** `UN1216DRTPLR02` — of waarom een regel het geen naam kan geven, en **Toevoegen aan bewaking** toont de namen op dezelfde manier. Een apparaat dat een regel een naam geeft, bewaart de naam die discovery vond als zijn **Ontdekte naam**, en wordt gemaakt in de locatie die de locatietoewijzingsregels het geven, zodat zijn naam en zijn locatie altijd overeenkomen. Een latere scan hernoemt het nooit, ook niet als die een betere naam vindt. Een apparaat dat nog de naam heeft die discovery het gaf, zoals een apparaat dat onder zijn IP-adres werd geïmporteerd terwijl zijn scan nog liep, krijgt zijn naam van de regels zodra een voltooide scan er een betere naam voor vindt.

Om de apparaten die je al hebt met de regels in lijn te brengen, druk je op **Toepassen op bestaande apparaten** op de pagina Naamgevingsregels, of selecteer je apparaten in de lijst **Apparaten** en gebruik je **Naamgevingsregels toepassen**. Er wordt niets hernoemd tot je bevestigt: de voorvertoning toont elk apparaat waarvan de naam de regels niet volgt, met de naam die het zou krijgen, en de apparaten die een regel nog geen naam kan geven, met de reden, en telt de apparaten die ze al volgen. Apparaten die door discovery of door een regel een naam kregen, zijn aangevinkt; apparaten waarvan iemand de naam heeft getypt, staan er niet aangevinkt bij, zodat een naam die iemand heeft gekozen alleen verandert als je hem aanvinkt. Een apparaat dat al een nummer van zijn patroon draagt, houdt dat nummer. De regels toepassen vereist recht om de naamgevingsregels te bewerken en om elk netwerkapparaat in het project te bewerken.

### Automatisch importeren met auto-importregels

Elke scan met de hand beoordelen schaalt niet voorbij de eerste paar subnetten. **Netwerk → Regels → Regels voor automatisch importeren** is waar je de import één keer vastlegt: een regel zegt welke ontdekte hosts hij claimt (een IP-bereik, en optionele patronen voor systeemnaam, beschrijving en `sysObjectID`) en, optioneel, welk monitorsjabloon en welke [OID Collection Template](#sjablonen-voor-oid-verzameling) de apparaten krijgen die hij importeert. De monitor van een netwerkapparaatsjabloon leest de bevragingen van elk apparaat, die van een Ping-, IP-, poort- of NTP-sjabloon controleert het eigen adres van elk apparaat, en die van een Website-, API- of SSL-certificaatsjabloon controleert de URL van het sjabloon met het adres van elk apparaat als host. Een apparaat dat het project al heeft, krijgt de monitor van het sjabloon ook, tenzij het er al een heeft: een monitor van hetzelfde sjabloon, of van dezelfde soort die hetzelfde controleert, die ervoor is gemaakt, eraan is toegewezen, eraan is gekoppeld of het bewaakt. Een monitor van een andere soort, of een netwerkapparaatmonitor van een ander sjabloon of zonder sjabloon, houdt dat nooit tegen, dus een apparaat krijgt nooit twee keer dezelfde monitor en mist nooit de monitor die de regel geeft. Een monitor die de regel heeft gemaakt, telt nog steeds mee nadat iemand hem naar een ander sjabloon heeft verplaatst of heeft ontkoppeld, dus de regel maakt hem nooit opnieuw. Een regel die als uitsluiting is gemarkeerd, claimt niets en spreekt een veto uit over de andere: zo worden printers en telefoons uit een brede subnetregel gehaald.

Stel je een regel in op een ander sjabloon van hetzelfde soort, dan biedt het formulier aan de monitoren van de apparaten eerst daarheen te verplaatsen, en dat is de aanbevolen keuze. De andere wijzigingen van de regel worden meteen opgeslagen, de monitoren verhuizen op de server, elk met behoud van naam, geschiedenis, labels, eigenaren en incidenten, en de regel gebruikt het nieuwe sjabloon zodra ze er allemaal op staan, zodat hij een apparaat nooit een tweede monitor geeft. De pagina toont de voortgang van de verplaatsing, met **Stoppen** en **Opnieuw proberen**. **Opslaan zonder verplaatsen** stelt de regel meteen in op het nieuwe sjabloon en laat de monitoren zoals ze zijn: elk apparaat houdt zijn monitor en krijgt die van het nieuwe sjabloon ernaast.

In een regel bepaalt **Controleer elke** hoe vaak de sonde van de scan elk apparaat pollt dat de regel importeert, net als **Controleer elke** bij het importeren vanuit **Resultaten bekijken**; leeg is het elke 5 minuten. Een regel met **Hosts met alleen ping opnemen** aan importeert ook hosts die alleen op ping antwoordden, waaronder elke host die een [ICMP-scan](#icmp-scans) vindt, en geeft ook hun zijn monitorsjabloon: de sonde pingt ze, dus de controles van het sjabloon op of een apparaat bereikbaar is en op de traps die het stuurt, werken meteen voor ze, en zijn controles die een SNMP-walk lezen zodra het apparaat inloggegevens heeft.

Regels hebben geen eigen schema en hebben er ook geen nodig. Ingeschakelde regels draaien vanzelf tegen de resultaten van elke scan zodra die binnenkomen, inclusief de deelresultaten die een lange scan uploadt terwijl hij nog loopt, dus hosts worden binnen een minuut na het vinden geïmporteerd in plaats van aan het einde van het bereik. Zet **Deze scan herhalen** aan op een discovery-scan en het paar wordt een vaste afspraak: de scan scant zijn bereik opnieuw met jouw interval, en elke nieuwe host die hij vindt, wordt geïmporteerd zonder dat iemand ergens op drukt.

Een regel opslaan past hem ook toe op resultaten die het project al heeft: een regel die je vandaag schrijft of inschakelt, bereikt binnen ongeveer een minuut de hosts die in de afgelopen 24 uur zijn ontdekt, zodat een regel die na een scan is geschreven niet blijft wachten tot de scan opnieuw draait. Oudere resultaten blijven met rust, omdat een omgeving importeren die vorige maand is ontdekt een beslissing is, geen bijwerking van het opslaan van een regel. Wil je importeren wat een bereik vandaag bevat, klik dan bij zijn scan op **Opnieuw uitvoeren**: de nieuwe resultaten zijn vers, en de regels importeren ze binnen een minuut nadat ze binnenkomen. Wil je de oude resultaten importeren zoals ze zijn, gebruik dan de twee knoppen van een regel, die elke scan in het project bereiken, hoe oud ook:

- **Proefrun** beoordeelt elke voltooide scan en meldt wat de regel zou importeren en monitoren. Er wordt niets weggeschreven, dus het is de veilige manier om te zien wat een regel zou claimen voordat je hem op een productieomgeving inschakelt. Een uitgeschakelde regel kan een proefrun krijgen; alleen een echte run vereist dat hij is ingeschakeld, daarom begint een regel die in het dashboard is gemaakt met **Ingeschakeld** uit: doe een proefrun en zet hem dan aan.
- **Regel uitvoeren** doet dezelfde beoordeling en voert de import uit.

**Wie een regel mag uitvoeren.** Een run bereikt elke scan van het project, dus op **Proefrun** of **Regel uitvoeren** drukken vereist rechten die het hele project bereiken: recht om de regel te bewerken, om netwerkapparaten te maken en - als de regel een monitorsjabloon heeft - om monitors te maken, elk met bereik over alle resources in het project. Een recht dat beperkt is tot labels of tot eigen apparaten is niet genoeg, en een teamblokkade met labels op het maken van apparaten of monitors weigert de run. **Nu uitvoeren** van een locatietoewijzingsregel of een regel voor apparaatlabels vereist recht om de regel te bewerken en om netwerkapparaten te bewerken, op dezelfde manier met bereik over het hele project (zie [Regels uitvoeren op bestaande resources](/docs/configuration/run-rules-now#voordat-u-begint), dat elk recht noemt).

Grote omgevingen worden in gedoseerde batches geïmporteerd. Een apparaat of monitor maken doorloopt de volledige pipeline — locatietoewijzing, eigenaren, labels en, voor monitors, het abonnement, de status en het werk aan statuspagina's — dus een run maakt er een paar honderd van elk tegelijk in plaats van tienduizenden in één keer. Eén keer op **Regel uitvoeren** drukken stuurt zoveel batches aan als de omgeving nodig heeft en meldt het totaal, dus een scan van 900 routers is één druk op de knop. Als een run stopt terwijl er nog werk is, zegt het rapport precies hoeveel ("Stopped at the run cap with 409 active monitors still to create"), en nogmaals op de knop drukken gaat verder: al geïmporteerde hosts en al gemaakte monitors worden overgeslagen, dus opnieuw uitvoeren voegt nooit dubbel toe.

Apparaten en monitors zijn apart werk met aparte limieten: een regel die een monitorsjabloon krijgt nadat zijn apparaten zijn geïmporteerd, maakt helemaal geen apparaten, alleen monitors, en zijn rapport zegt dat.

### ICMP-scans

Met **ICMP (ping)** als **Scanmethode**, waarmee een nieuwe scan begint, is een scan een gewone ICMP-scan: hij pingt elk adres in het bereik, meldt welke antwoordden en stuurt helemaal geen SNMP-pakket. Het formulier heeft geen stap SNMP-inloggegevens, dus het is één pagina met **Scan starten** erop, en er wordt geen versie, community string of v3-inloggegeven gevraagd of op de scan opgeslagen.

Je kunt de methode later wijzigen via **Bewerken** van de scan. Een gewijzigde methode voert de scan opnieuw uit: de hosts die de laatste run vond, worden gewist, en apparaten die je al hebt geïmporteerd, blijven zoals ze zijn.

Grijp naar zo'n scan als:

- Je geen SNMP-inloggegevens hebt voor het bereik: een lab, een netwerk van een tenant, een subnet dat je hebt geërfd. Een ICMP-scan vertelt je wat daar leeft zonder dat je eerst een community string hoeft te raden.
- Je een inventarisscan wilt in plaats van een identiteitscontrole: wat antwoordt er in dit bereik, niet welk model het is. Hij is ook de snelste van de twee, omdat hij de SNMP-controle en de time-out per host overslaat bij hosts die op ping antwoorden maar geen SNMP met je willen praten.

Twee dingen om te weten voordat je er een uitvoert:

- De sonde heeft een runtime nodig die ICMP toestaat. De scan pingt met `fping`, één proces voor duizenden adressen, en geeft elk adres de twee echo's met een seconde ertussen die `ping` het zou geven. Als `fping` ontbreekt of faalt, voert de scan in plaats daarvan de `ping` van het besturingssysteem één keer per adres uit, wat de sonde meer CPU kost. Beide hebben de capability `NET_RAW` nodig, of een `net.ipv4.ping_group_range` die de gebruiker van de sonde omvat (`fping` vanaf versie 5.2). De eigen deployments van OneUptime hebben het een of het ander: `docker-compose.base.yml` voegt de capability toe, de Helm-chart stelt het bereik in, en het sonde-image heeft beide programma's. Een fout hier betekent meestal dat een geharde Kubernetes-`securityContext` de sonde belet te pingen, of dat een eigen sonde-image zowel `fping` als `ping` heeft weggelaten. Een ICMP-scan heeft dan niets meer om te proberen, dus hij mislukt met een melding die dat zegt, in plaats van een leeg bereik te melden. Als ping halverwege stopt met werken, houdt de scan de hosts die hij al heeft bevestigd en zegt hij dat het bereik niet volledig is gecontroleerd.
- Alles wat hij vindt, wordt geïmporteerd als door een sonde gepold apparaat zonder inloggegevens, dat vanaf zijn eerste poll door de sonde van de scan wordt gepingd. Voeg inloggegevens toe, op het apparaat of als profiel erop of op zijn locatie, wanneer je ze hebt, en de sonde begint het apparaat ook te walken.

Een ICMP-scan vindt alleen hosts die op ICMP-echo antwoorden. Hosts die ping laten vallen (Windows-hosts standaard, en vaak beheer-VLAN's) blijven er onzichtbaar voor, ook als ze op SNMP antwoorden. Een SNMP-scan dekt dat geval: als zijn pingronde helemaal geen SNMP-responder vindt, gaat hij terug en vraagt hij ook de stille adressen via SNMP. Dus als je beheerde apparaten in een bereik verwacht en een ICMP-scan leeg terugkomt, zet de **Scanmethode** dan op **SNMP**.

## Waarschuwingen

Pollen geeft je status, inventaris en grafieken. Incidenten, waarschuwingen en oproepen hebben een monitor nodig, en er zijn twee manieren om er een te krijgen: een waarschuwingsbeleid dat een monitor bijhoudt op elk apparaat van een set, of een monitor die je voor één apparaat maakt.

### Waarschuwingsbeleid

**Netwerk → Instellingen → Waarschuwingsbeleid** is waar de waarschuwingen van een vloot één keer worden vastgelegd. Een beleid zegt welke apparaten (een bereik van locaties, apparaatrollen en labels) en waarop ze waarschuwen (een monitorsjabloon voor netwerkapparaten), dus "elke magazijnswitch opent een incident als hij onbereikbaar wordt" is één rij in plaats van tweehonderd monitors.

```mermaid title="Wat een waarschuwingsbeleid bijhoudt"
flowchart TB
    Scope["Bereik: locaties, rollen<br/>en labels"]
    Template["Monitorsjabloon voor<br/>netwerkapparaten"]
    Match["Elk door een sonde gepold<br/>apparaat binnen het bereik"]
    Monitors["Eén monitor per apparaat,<br/>naar het apparaat genoemd"]
    Alerts["Incidenten en waarschuwingen"]
    Scope --> Match
    Match --> Monitors
    Template --> Monitors
    Monitors -->|"Criterium vervuld"| Alerts
```

OneUptime houdt dan één netwerkapparaat-monitor bij per apparaat dat past, gemaakt uit het sjabloon, terwijl apparaten worden toegevoegd, tussen locaties worden verplaatst, nieuwe labels krijgen, worden gearchiveerd en worden verwijderd; de tweehonderdeerste switch is gedekt op het moment dat hij wordt ontdekt. Een wijziging aan een paar apparaten wordt meteen toegepast, en een ronde elke vijf minuten brengt grotere wijzigingen binnen, zoals duizend apparaten naar een locatie verplaatsen.

- **Bereik** is EN tussen soorten en OF binnen een soort: een apparaat moet passen op de locaties en de rollen en de labels, waarbij "in locatie A of locatie B" door elk van beide wordt vervuld. Een lege soort past op alles, dus een beleid met elke soort leeg dekt elk apparaat in het project, en de tabel zet er **Alle apparaten** bij.
- Alleen door een sonde gepolde apparaten die een sonde hebben, worden gedekt. Een apparaat met de override met gekoppelde monitor heeft al een eigen monitor, en een gearchiveerd apparaat blijft buiten beschouwing.
- Ingerichte monitors worden naar het apparaat genoemd en gelijk gehouden met het sjabloon: bewerk de criteria van het sjabloon en elke monitor volgt; bewerk een ingerichte monitor met de hand en de volgende synchronisatie overschrijft hem. Een beleid uitschakelen zet zijn monitors stil zonder ze te verwijderen; een beleid verwijderen verwijdert de monitors die het heeft ingericht.
- Wat iemand met de hand aan- of uitzet, blijft zo. Een ingerichte monitor die iemand heeft uitgezet, blijft uit tot iemand hem weer aanzet, wat er ook verandert aan het beleid of het apparaat: een uitgeschakeld beleid weer inschakelen zet alleen de monitors aan die het uitschakelen ervan had uitgezet. Een monitor die iemand aanzet terwijl het beleid uitgeschakeld is, blijft draaien.
- Verplaatst iemand een ingerichte monitor naar een ander sjabloon, of ontkoppelt iemand hem van het sjabloon van het beleid, dan is hij vanaf dat moment van jou: het beleid laat hem los, vervangt of verwijdert hem nooit, en geeft zijn apparaat geen andere monitor. Zie [Monitorsjablonen](/docs/monitor/monitor-templates).
- Stel je een beleid in op een ander sjabloon, dan verhuizen de monitoren ervan daarheen in plaats van te worden vervangen. Voor het opslaan zegt het formulier hoeveel monitoren verhuizen: elke monitor krijgt de criteria, het interval en de sonde-overeenstemming van het nieuwe sjabloon, behoudt zijn naam, geschiedenis, labels, eigenaren en incidenten, en blijft van het beleid. De verplaatsing loopt op de server, met de voortgang op de pagina, en een monitor die iemand intussen heeft verplaatst of ontkoppeld, blijft zoals die persoon hem heeft ingericht.
- Een sjabloon kan maar één beleid dragen, en kan niet tegelijk door een auto-importregel worden gekozen, omdat een ingerichte monitor bij één apparaat en één sjabloon hoort. Het formulier weigert die keuzes met een zin. Een beleid overleeft zijn sjabloon: het houdt zijn naam en bereik, richt niets in tot er een ander sjabloon wordt gekozen, en staat zonder sjabloon in de tabel.

> [!IMPORTANT]
> Elke monitor die een beleid inricht, telt mee voor je abonnement. Een beleid over een grote omgeving is veel monitors uit één keer opslaan, dus de bevestiging van het aanbevolen beleid noemt het aantal apparaten van het project voordat het iets maakt.

De kolom **Covered Devices** van de tabel toont **Nog niet geteld** tot de eerste synchronisatie van het beleid, en **Laatste synchronisatie** zegt wanneer dat was, of waarom het mislukte.

Zolang er nog geen beleid is, biedt de pagina **Create the recommended policy** aan: een monitorsjabloon **Network device alert pack (recommended)**, met het [aanbevolen waarschuwingspakket](#aanbevolen-waarschuwingspakket), en een beleid **Alert on every device** dat het op het hele project toepast. Het sjabloon wordt teruggevonden aan een markering in zijn beschrijving, dus de actie maakt nooit een tweede kopie, en het is een monitorsjabloon dat je ook kunt gebruiken voor monitors die je zelf maakt. Versmal daarna het bereik van het beleid als het hele project te veel is.

### Eén apparaat tegelijk

Open de pagina van het apparaat en klik op **Monitor maken** op de kaart **Monitors alerting on this device**. Het monitorformulier opent met het type Netwerkapparaat en het apparaat gekozen, en het [aanbevolen waarschuwingspakket](#aanbevolen-waarschuwingspakket) ingevuld: bekijk het, stel ernstniveaus en dienstroosterbeleid in, en sla op.

De meeste switches, routers, firewalls en printers bieden op hun eigen adres ook een webinterface. **Webinterface monitoren**, op dezelfde kaart, opent daarvoor een **Website**-monitor: `https://` op het adres van het apparaat, met **Zelfondertekende certificaten toestaan** aan, omdat de webinterface van een apparaat er bijna altijd een heeft, gecontroleerd vanaf de eigen sonde van het apparaat en genoemd naar het apparaat. Pas de URL aan als de interface antwoordt via `http`, op een andere poort of onder een pad, en sla daarna op. De kaart toont de monitor zolang zijn naam de naam van het apparaat bevat en zijn URL op het adres van het apparaat ligt; de status van het apparaat verandert er niet door.

Om er een te maken vanuit **Monitoren**:

1. Ga naar **Monitoren** en klik op **Monitor maken**.
2. Kies **Netwerkapparaat** als monitortype.
3. Kies het netwerkapparaat waarop gewaarschuwd moet worden. Alles over het verzamelen van gegevens — hostnaam, inloggegevens, schema, interfacewalks, gezondheids-OID's — komt van het apparaat; de monitor kiest alleen waarop gewaarschuwd wordt, via zijn criteria.

Een netwerkapparaat-monitor heeft geen eigen interval: hij wordt beoordeeld telkens als de pollresultaten van het apparaat binnenkomen, en telkens als er een trap van het apparaat binnenkomt.

Als de polls stoppen, wordt de monitor toch beoordeeld. Zodra een apparaat drie pollintervallen, en minstens tien minuten, geen poll heeft gehad, worden zijn monitors één keer, telkens wanneer de polls stoppen, beoordeeld als een poll die het apparaat niet kon bereiken (een controle draait elke vijf minuten): een criterium dat past bij **SNMP-apparaat is online** of **Apparaat is bereikbaar (ICMP)** op False, zoals **Device unreachable**, gaat af, en het incident zegt waarom er geen poll kwam, bijvoorbeeld dat de sonde uitgevallen is of dat het apparaat geen sonde heeft. Een apparaat waarvan het pollen uit staat, of dat de [override met gekoppelde monitor](#de-override-met-gekoppelde-monitor) gebruikt, blijft buiten beschouwing. De volgende poll beoordeelt de monitor zoals altijd. Een sonde die achterloopt, is echter geen apparaat dat uitgevallen is: ze pollt eerst de apparaten die het langst hebben gewacht, en de rest wacht op zijn beurt, dus zolang de sonde van een apparaat verbonden is en achterloopt, mag het apparaat zoveel langer zonder poll blijven als de sonde achterloopt, plus vijf minuten. Loopt de sonde 20 minuten achter, dan heeft een apparaat dat elke 5 minuten wordt gepold 40 minuten. Tot dan houden zijn monitors de status van hun laatste poll en roepen ze niemand op, en de poll die het apparaat bereikt, beoordeelt ze, zodat een apparaat dat uitgevallen is pas dan zijn incident opent. Een apparaat dat langer zonder poll blijft dan de achterstand van zijn sonde verklaart, wordt beoordeeld als onbereikbaar, en het incident zegt dat de achterstand het wachten niet verklaart. De eerste keer dat een sonde de monitors van haar apparaten tegenhoudt terwijl ze achterloopt, krijgen haar eigenaren, of de Projecteigenaren als ze er geen heeft, één keer bericht, zoals wanneer haar verbinding wegvalt, met hoeveel ze achterloopt en hoeveel van haar apparaten wachten. Gebruik een sondestatusmonitor om iemand op te roepen telkens wanneer een sonde achterraakt. Een sonde waarvan de verbinding weg is, loopt niet achter: haar apparaten worden na drie pollintervallen als onbereikbaar beoordeeld, zoals hierboven.

Een monitor die je voor een apparaat maakt, wordt aan dat apparaat toegewezen: een die je vanaf de kaart maakt, en een die je vanuit **Monitoren** maakt op het adres van een apparaat dat zijn sondes kennen, gevonden zoals de hosts van een scan: een apparaat dat ze pollen, en anders het enige met dat adres op een locatie waar ze apparaten pollen of de standaardsonde zijn. Sondes die niets pollen en van geen enkele locatie de standaardsonde zijn, wijzen hem alleen toe aan een apparaat zonder locatie dat als enige in het project dat adres heeft, zodat een monitor nooit op de gok aan het apparaat van een andere locatie wordt toegewezen. In alle andere gevallen kies je het apparaat bij **Netwerkapparaat** onder **Meer velden** in het formulier, of wijzig je het later op de kaart **Details** van de monitor. **Bestaande monitor toevoegen**, op de kaart van het apparaat, wijst er een toe die je eerder hebt gemaakt. Een toegewezen monitor wordt getoond op de pagina's van het apparaat, wat hij veroorzaakt, wordt aan het apparaat gekoppeld, en een import of een regel voor automatisch importeren telt hem mee, zodat het apparaat nooit een tweede monitor van dezelfde soort krijgt. **Verwijderen**, op de rij van een toegewezen monitor, heft de toewijzing op nadat je bevestigt: hij wordt niet meer bij het apparaat getoond, wat hij vanaf dan veroorzaakt, wordt niet aan het apparaat gekoppeld, en imports en regels voor automatisch importeren tellen hem niet meer mee. De monitor zelf blijft ongewijzigd controleren. Een monitor die het apparaat om een andere reden toont, zoals een die een import voor het apparaat heeft gemaakt of de monitor waaraan het gekoppeld is, heeft geen **Verwijderen**. Veranderen de sondes van een monitor, dan bepaalt OneUptime de toewijzing op dezelfde manier opnieuw. Een monitor die aan geen apparaat is toegewezen, wordt toegewezen aan het apparaat dat zijn sondes nu zien. Een toewijzing die OneUptime heeft gemaakt, gaat over naar dat apparaat, of vervalt als ze er geen zien of er twee niet uit elkaar kunnen houden. Een toewijzing die je zelf hebt gemaakt of opgeheven, blijft zoals je hem hebt achtergelaten, net als een die is gemaakt voordat OneUptime bijhield wie hem maakte. Elke wijziging wordt in de feed van de monitor vermeld. Onder de monitoren van het apparaat toont zijn kaart de monitoren die zijn adres controleren maar aan geen apparaat zijn toegewezen. **Toevoegen** wijst er een toe waarvan de sondes dit apparaat zien. Een monitor waarvan de sondes het niet kunnen onderscheiden van een ander apparaat met dat adres, of die geen apparaat pollen en van geen enkele locatie de standaardsonde zijn, zegt waarom en noemt de andere apparaten: controleert hij dit apparaat, wijs hem dan toe met **Bestaande monitor toevoegen**.

### Incidenten en waarschuwingen van een apparaat

Een incident of een waarschuwing kan over een netwerkapparaat gaan. Kies het apparaat onder **Andere getroffen resources** wanneer je een incident meldt of een waarschuwing maakt, of laat een monitor het koppelen: wat een monitor veroorzaakt, wordt gekoppeld aan het apparaat waarover hij rapporteert — het apparaat dat een netwerkapparaat-monitor bewaakt, het apparaat dat aan de monitor is gebonden, het apparaat waarvoor een discovery-import de monitor heeft gemaakt, en het apparaat waaraan een monitor die je zelf hebt gemaakt, is toegewezen.

De pagina's **Incidenten** en **Waarschuwingen** van het apparaat, onder **Activiteit** in zijn menu, tonen wat eraan gekoppeld is, en het menu en het overzicht van het apparaat tellen de openstaande. **Incident melden** en **Waarschuwing maken** op die pagina's beginnen met het apparaat al gekozen.

### Standaardwaarden voor aangepaste velden

Als je project aangepaste monitorvelden definieert — leverancier, configuratie-item, verantwoordelijke dienst, wat je CMDB ook nodig heeft —, kan een monitorsjabloon ze invullen. Open het sjabloon vanuit **Monitoren → Instellingen → Sjablonen** en stel de **Standaardwaarden voor aangepaste velden** in.

Elke monitor die daarna uit dat sjabloon wordt gemaakt, krijgt die waarden mee: monitors die je maakt met **Monitor aanmaken vanaf sjabloon**, en monitors die een auto-importregel of een waarschuwingsbeleid maakt als een [discovery-scan](#apparaten-ontdekken-met-een-netwerkscan) duizend apparaten tegelijk binnenbrengt.

- Een veld dat leeg blijft op het sjabloon, is geen standaard: elke monitor blijft het zelf invullen, dus een sjabloon kan de leverancier voor een hele switchvloot instellen terwijl het configuratie-item per apparaat blijft.
- Standaarden gelden bij het maken van een monitor, niet voor monitors die al bestaan. **Aangepaste velden synchroniseren naar gekoppelde monitors**, op dezelfde kaart, zet ze op de bestaande monitors. Het overschrijft de velden die het sjabloon instelt, ook met de hand getypte waarden, en de bevestiging noemt die velden eerst; velden die het sjabloon leeg laat, worden nooit aangeraakt.

Een gewone **Synchroniseren vanuit sjabloon** laat aangepaste velden met rust: criteria of een interval doorzetten, herschrijft nooit de waarden op je monitors.

## Monitoringcriteria

Criteria controleren elk pollresultaat en elke trap, en openen incidenten of waarschuwingen.

### Beschikbare filtertypen

| Filtertype | Wat het controleert | Bij een poll met alleen ping |
| --- | --- | --- |
| SNMP Device Is Online | Of het apparaat bereikbaar is, via ping of SNMP: hetzelfde oordeel als zijn status. Ondanks de naam is een apparaat dat op ping antwoordt online terwijl zijn SNMP niet werkt. | Beoordeeld |
| Device Is Reachable (ICMP) | Of het apparaat bij deze poll op de ping van zijn sonde antwoordde, wat SNMP ook deed. | Beoordeeld |
| ICMP Response Time (in ms) | De gemiddelde round-triptijd van de ping van de poll. Geen oordeel bij een poll waarvan de ping geen echo terugkreeg. | Beoordeeld |
| ICMP Packet Loss (in %) | Het aandeel van de echoverzoeken van de ping waarop het apparaat niet antwoordde. | Beoordeeld |
| SNMP Walk Is Succeeding | Of de laatste SNMP-walk is gelukt. Onwaar is de toestand "SNMP failing": bereikbaar, maar interfaces en inventaris worden niet meer ververst. | Niet beoordeeld |
| SNMP Response Time (in ms) | De responstijd van de walk in milliseconden, nooit die van de ping. | Niet beoordeeld |
| SNMP OID Value | De waarde die één OID teruggaf. | Niet beoordeeld |
| SNMP OID Exists | Of een OID een waarde teruggeeft. | Niet beoordeeld |
| SNMP OID Rate (per second) | Hoe snel een teller-OID sinds de vorige poll per seconde is gegroeid: een teller groeit alleen maar, dus waarschuw hierop en niet op zijn waarde. Geen oordeel tot hij twee keer is gelezen. | Niet beoordeeld |
| SNMP Interface Is Down | Waar als een administratief ingeschakelde interface operationeel uitgevallen is, of als het apparaat de interface die het criterium noemt niet meer vermeldt. | Niet beoordeeld |
| SNMP Interface Utilization (in %) | De linkbenutting van de drukste interface. | Niet beoordeeld |
| SNMP Interface Errors (per second) | Het foutpercentage van de slechtste interface. | Niet beoordeeld |
| SNMP Fibre Channel Counter (per second) | Eén Fibre Channel-teller van de poorten van een SAN-switch — CRC-fouten, verworpen frames, creditverlies en de rest — per seconde, op de slechtste poort binnen het bereik; `*` geeft één waarschuwing per poort. | Niet beoordeeld |
| SNMP Transceiver Not Detected | Waar als een poort die een optic had, er twee polls op rij geen heeft gemeld, terwijl de poort ingeschakeld is. | Niet beoordeeld |
| SNMP Transceiver Past Alarm Threshold | Waar als een meting van een optic op of voorbij een alarmdrempel zit die het apparaat meldt, of het apparaat signaalverlies of een zenderfout meldt. | Niet beoordeeld |
| SNMP Transceiver Past Warning Threshold | Hetzelfde bij de waarschuwingsdrempels; een optic voorbij een alarmdrempel telt ook. | Niet beoordeeld |
| SNMP Transceiver RX Power Drop (in dB) | Hoeveel het ontvangstvermogen van een optic onder zijn beste daggemiddelde van de laatste 30 dagen ligt. | Niet beoordeeld |
| SNMP Transceiver Reading | Eén meting — RX- of TX-vermogen (dBm), temperatuur (°C), voedingsspanning (V) of biasstroom (mA) — tegen een eigen waarde, voor apparaten die geen drempels melden. Vervuld als een lane van een optic binnen het bereik overeenkomt. | Niet beoordeeld |
| SNMP Table Value | Eén kolom van een [SNMP-tabel](#snmp-tabellen), rij voor rij. Vervuld als een rij binnen het bereik overeenkomt; Row `*` geeft één waarschuwing per rij. | Niet beoordeeld |
| SNMP Table Row Is Unhealthy | Waar als een rij binnen het bereik een status heeft buiten de gezonde waarden van haar kolom. Row `*` geeft één waarschuwing per rij. | Niet beoordeeld |
| SNMP Table Row Count | Hoeveel rijen een tabel, of de rijen binnen het bereik, heeft. | Niet beoordeeld |
| SNMP Trap Received (Trap OID) | Vervuld als er een trap met de opgegeven OID van het apparaat binnenkomt. | Door traps aangestuurd |
| SNMP Trap Varbind Value | De waarden die een trap meedraagt, of één varbind ervan. | Door traps aangestuurd |

Bij een poll waarin geen walk draaide, geven de criteria met "Niet beoordeeld" geen oordeel in plaats van een negatief oordeel. Een criterium dat een incident opent als de SNMP-responstijd te hoog is, kan niet afgaan op een apparaat dat alleen wordt gepingd, dus een apparaat met alleen ping dat door walkgebaseerde criteria wordt bewaakt, geeft nooit vals alarm. Een poll die de interfaces of een tabel van het apparaat niet kon lezen, of via SNMP geen antwoord kreeg, geeft daarover ook geen oordeel: een incident dat voor een ervan openstaat, blijft open tot een poll die weer leest.

De ICMP-controles lezen de ping die elke poll al vanaf de sonde van het apparaat verstuurt, naast zijn SNMP-walk, dus ze hebben geen Ping-monitor en geen update van de sonde nodig. Ze kunnen over een tijdsperiode worden beoordeeld, zoals de controles op de responstijd. Een poll van een sonde die te oud is om te pingen, geeft er geen oordeel over.

De interfacecontroles hebben **Walk Interfaces** aan nodig in de pollinstellingen van het apparaat, zoals standaard het geval is. De OID-controles lezen de ingestelde gezondheids-OID's van het apparaat. Administratief uitgeschakelde interfaces zijn bewust uitgevallen en tellen nooit als storingen.

**SNMP-interfacegebruik (in %)** neemt ook **Afwijkend hoog**, **Afwijkend laag** en **Afwijkend**, met **Gevoeligheid** en **Baseline-venster** zoals bij een [Metrics-monitor](/docs/monitor/metrics-monitor). Elke interface binnen het bereik wordt vergeleken met haar eigen benutting op hetzelfde uur van de week op eerdere dagen, zoals deze stap van de monitor haar heeft gepolld, dus een back-uplink die elke nacht vol draait, wordt beoordeeld op haar eigen nachten, niet op de rustige poorten ernaast. Het incident of de waarschuwing noemt de interface die het verst buiten haar bereik ligt, en hoeveel andere buiten het hunne liggen. Een interface leert nog, en geeft niets, totdat dat uur van de week twee weken van haar geschiedenis heeft.

Benutting die is gepolld voordat elke stap zijn eigen geschiedenis kreeg, hoort bij geen enkele stap. Een monitor met één stap leest haar als de zijne en hoeft dus niet opnieuw te leren; een monitor met meerdere stappen laat haar weg, en elke stap leert van zijn eigen polls. De geschiedenis van een interface reikt zo ver terug als monitormetrics worden bewaard: 30 dagen, tenzij een zelfgehoste installatie dat wijzigt. Worden ze korter dan twee weken bewaard, dan vergelijkt een monitor met één stap elke interface met het bereik van al zijn interfaces samen, en blijft een monitor met meerdere stappen leren.

Criteria voor SNMP-tabellen kiezen een tabel, een kolom (voor SNMP Table Value) en een rijbereik. Leeg beoordeelt elke rij als één gecombineerde waarschuwing; `*` geeft een aparte waarschuwing voor elke rij, die elk zelfstandig worden opgelost en naar hun rij zijn genoemd; al het andere noemt één rij op naam of index. Getallen worden als getallen vergeleken, en tekst zowel met de ruwe waarde als met haar label, dus Niet gelijk aan `active` en Niet gelijk aan `1` vangen allebei een uitgevallen Sophos-tunnel. Een tabel waarvan de walk bij deze poll mislukte, wordt niet beoordeeld in plaats van als leeg gelezen, en tabelcriteria beoordelen alleen de huidige walk, geen tijdsperiode.

Transceivercriteria hebben een bereik zoals de interfacecontroles: leeg beoordeelt elke optic als één gecombineerde waarschuwing, `*` geeft een aparte waarschuwing voor elke poort met een optic (elk zelfstandig opgelost en naar haar poort genoemd), en al het andere noemt één poort op naam of alias. Ze beoordelen de [transceivers](#transceivers) van het apparaat zoals ze bij deze poll zijn, die hun geschiedenis al meedragen — hoeveel polls een optic al ontbreekt, een maand ontvangstvermogen —, dus ook zij worden niet over een tijdsperiode beoordeeld. Een poll waarvan het lezen van de transceivers mislukte, laat ze de laatste goede meting beoordelen, dus een open waarschuwing wordt niet opgelost bij een poll die niet kon kijken.

### De criteria van een nieuwe monitor

Een nieuwe netwerkapparaatmonitor begint met drie criteria. Ze worden op volgorde gecontroleerd, en het eerste criterium dat overeenkomt, bepaalt de status van de monitor:

| Criterium | Komt overeen als | Status | Geeft |
| --- | --- | --- | --- |
| Offline | Het apparaat antwoordt noch op ping noch op SNMP: **SNMP-apparaat is online** staat op Onwaar. | Offline | Een incident |
| SNMP werkt niet | Het apparaat antwoordt op ping, **Apparaat is bereikbaar (ICMP)** staat op Waar, terwijl zijn walk mislukt, **SNMP-walk slaagt** staat op Onwaar. | Online | Een waarschuwing, met het waarschuwingsniveau van het project |
| Online | Het apparaat antwoordt op ping of SNMP. | Online | Niets |

Als SNMP niet werkt, is het apparaat niet offline. Een gewijzigde community string, een gestopte SNMP-agent of een ACL stopt de walk op elk apparaat waar die mee te maken heeft, terwijl elk daarvan nog steeds op ping antwoordt en verkeer doorstuurt. Eén probleem met inloggegevens op 3.000 switches betekent 3.000 waarschuwingen die zeggen dat SNMP niet werkt, met één ding om op te lossen, in plaats van 3.000 apparaten die offline staan op je statuspagina's. De waarschuwing wordt opgelost bij de eerste poll waarvan de walk slaagt.

Het criterium "SNMP werkt niet" zet de status zelf op Online, zodat een apparaat dat één poll offline was en terugkwam terwijl SNMP nog steeds niet werkte, bij die poll Online is, met de waarschuwing.

Offline vraagt dat beide mislukken, niet alleen de ping, omdat apparatuur achter een ACL die ICMP van de sonde laat vallen nog steeds op SNMP antwoordt, en online is. Als elk apparaat dat je bewaakt op ping antwoordt, kun je in plaats daarvan **Apparaat is bereikbaar (ICMP)** op Onwaar je Offline maken, en criteria **ICMP-reactietijd (in ms)** of **ICMP-pakketverlies (in %)** toevoegen voor een trage verbinding of een verbinding met pakketverlies. Een apparaat dat alleen wordt gepingd, krijgt nooit te horen dat zijn SNMP niet werkt: zonder walk wordt dat criterium niet beoordeeld.

Monitors die hiervoor zijn gemaakt, houden de criteria die ze hebben. Om er een de nieuwe criteria te geven, voeg je ze toe in het criteriaformulier van de monitor, of in het sjabloon waaruit de monitors worden gemaakt, en gebruik je **Synchroniseren vanuit sjabloon**.

### Aanbevolen waarschuwingspakket

Klik op **Add Recommended Alerts** in het criteriaformulier om een kant-en-klare set criteria toe te voegen: de waarschuwingen die de meeste netwerkbeheerders willen, zonder ze elke keer met de hand te bouwen. Het pakket wordt ingevuld als je een monitor maakt vanaf de apparaatpagina, en het is wat het sjabloon van het aanbevolen waarschuwingsbeleid meedraagt.

| Criterium | Gaat af als | Maakt |
| --- | --- | --- |
| Device unreachable | Het apparaat stopt met antwoorden op ping en SNMP. | Incident |
| SNMP walk failing | Het apparaat antwoordt op ping maar zijn SNMP-walk mislukt. Het houdt de monitor online. | Waarschuwing |
| Interface down | Een administratief ingeschakelde interface valt operationeel uit. | Incident |
| Interface saturated | Een interface draait boven 80% benutting. | Waarschuwing |
| Interface errors | Een interface registreert meer dan 1 fout per seconde. | Waarschuwing |
| Transceiver not detected | Een optic wordt twee polls op rij niet meer gedetecteerd in een poort die nog ingeschakeld is. | Waarschuwing |
| Transceiver past its alarm threshold | Een meting van een optic zit voorbij een alarmdrempel die het apparaat meldt, of het apparaat meldt signaalverlies of een zenderfout. | Waarschuwing |
| Transceiver RX power dropping | Een optic ontvangt minstens 2 dB minder licht dan op zijn beste dag van de laatste 30. | Waarschuwing |

Als het apparaat [SNMP-tabellen](#snmp-tabellen) walkt die gezonde waarden declareren, voegt het pakket ook één criterium **SNMP-tabelrij is ongezond** toe per zo'n tabel, met Row `*`: een incident per rij voor tunnels, routeringsburen en de access points van een controller ("IPsec Tunnels: row unhealthy", of "Access Points: row unhealthy" voor een access point dat van zijn controller verdwenen is), en een waarschuwing per rij voor hardwaretabellen en radio's.

SNMP walk failing is bewust een waarschuwing en geen incident: het apparaat is niet uitgevallen, dus iemand er om 2 uur 's nachts voor wakker maken zou verkeerd zijn, maar zijn inventaris wordt niet meer ververst en iemand moet de inloggegevens repareren. Het gaat nooit af op een apparaat met alleen ping, omdat het criterium niet wordt beoordeeld als er geen walk draaide, en ook niet op een apparaat dat nergens op antwoordt, want dat is een zaak voor **Device unreachable**: het controleert ook **Apparaat is bereikbaar (ICMP)**.

Het zet ook de status van de monitor op online als het overeenkomt. Zijn waarschuwing wordt opgelost bij de eerste poll waarvan de walk slaagt.

De andere waarschuwingen van het pakket wijzigen geen status, en een criterium dat geen status wijzigt, beslist er geen: de status komt van de criteria die hem wijzigen, Device unreachable, Interface down en de incidenten van de tabellen, en als geen daarvan overeenkomt, staat de monitor op zijn standaardstatus, online. Een apparaat dat een poll miste en terugkwam met een poort boven 80%, een poort die fouten logt, een optic voorbij zijn drempel of een uitgevallen ventilator, is bij die poll dus online, met de waarschuwing open. Vroeger bleef het offline zolang een van die waarschuwingen bleef overeenkomen, met zijn incident opgelost en zijn statuspagina rood: alleen het eerste criterium dat overeenkwam, bepaalde de status. Monitors die eerder uit het pakket zijn gemaakt, hoeven hiervoor niet te worden gewijzigd. Om **SNMP walk failing** stil te houden op een apparaat dat nergens op antwoordt, voeg je **Apparaat is bereikbaar (ICMP)** op Waar toe aan dat criterium op een sjabloon of monitor die eerder uit het pakket is gemaakt, en gebruik je daarna **Synchroniseren vanuit sjabloon** op de monitors van het sjabloon; de monitors van een waarschuwingsbeleid volgen vanzelf hun sjabloon.

Elk criterium van het pakket controleert iets eigens, dus elk opent zijn eigen waarschuwing of incident, wat er bij dezelfde poll verder ook overeenkomt: een poort boven 80% en een poort die fouten logt bij één poll zijn **Interface saturated** en **Interface errors**, twee waarschuwingen, die elk worden opgelost als hun eigen probleem verdwijnt. Een criterium dat je toevoegt en dat hetzelfde controleert als een van die van het pakket met een andere drempel, zoals een kritiek niveau boven 95% voor **Interface saturated**, is een niveau ervan: het apparaat of de poort krijgt één waarschuwing, van degene van de twee die als eerste in de lijst staat.

De drie transceivercriteria geven één waarschuwing per poort (`*`), en zijn om dezelfde reden waarschuwingen en geen incidenten: een donkere optic haalt zijn interface al onderuit, en Interface down roept daarvoor iemand op, terwijl deze zeggen waarom, of waarschuwen voordat het gebeurt. 2 dB is ongeveer een derde van het licht kwijt: ruim voorbij de paar tienden van een dB waarmee een gezonde verbinding van dag tot dag schommelt, en vroeg genoeg om een connector schoon te maken voordat de verbinding haar marge verliest. Geen van de drie kan afgaan op een apparaat dat geen optics meldt.

Kies na het toevoegen van het pakket zoals gewoonlijk ernstniveaus en dienstroosterbeleid voor elk criterium; de drempels zijn te bewerken zoals bij elk criterium dat je zelf bouwt.

## SNMP-traps

Pollen vangt een probleem bij de volgende poll; traps vangen het binnen seconden. Elke sonde draait een SNMP-trapontvanger die v1-, v2c- en v3-traps en -informs aanneemt en ze doorstuurt naar OneUptime. Hij bevestigt elke inform die hij aanneemt, zodat het apparaat hem niet opnieuw stuurt.

```mermaid title="Van een trap naar een incident"
flowchart TB
    Device["Netwerkapparaat"]
    Probe["Trapontvanger van<br/>de sonde, UDP 162"]
    Match["OneUptime koppelt het<br/>bron-IP aan een apparaat"]
    Monitors["De netwerkapparaat-<br/>monitors van het apparaat"]
    Incident["Incident of waarschuwing"]
    Device -->|"Trap"| Probe
    Probe -->|"Doorgestuurd"| Match
    Match --> Monitors
    Monitors -->|"Criterium vervuld"| Incident
```

### De trapontvanger inschakelen

De ontvanger staat standaard aan en luistert op UDP 162. Configureer hem op de sonde met omgevingsvariabelen:

| Omgevingsvariabele | Beschrijving | Standaard |
| --- | --- | --- |
| `PROBE_SNMP_TRAP_RECEIVER_ENABLED` | Zet op `false` om de trapontvanger uit te zetten. | `true` |
| `PROBE_SNMP_TRAP_RECEIVER_PORT` | De UDP-poort waarop de ontvanger luistert. | `162` |
| `PROBE_SNMP_TRAP_RATE_LIMIT_PER_MINUTE` | Hoeveel traps hij per minuut doorstuurt voordat hij de rest laat vallen. | `300` |
| `PROBE_SNMP_ENGINE_ID` | De SNMPv3-engine-ID van de sonde, in hex (5 tot 32 octetten). Stel hem alleen in om de engine-ID te houden van een ontvanger die deze sonde vervangt. | Afgeleid van de ID van de sonde |

De limiet geldt voor alle apparaten samen. Is hij opgebruikt, dan komen de traps van een apparaat dat er minder dan een tiende van stuurde nog steeds door, tot nog eens zoveel voor al die apparaten samen, zodat één luidruchtig apparaat de andere niet het zwijgen oplegt. De sonde laat de rest vallen en logt hoeveel, en welk adres de meeste stuurde. Een inform die hij laat vallen, bevestigt hij niet, zodat het apparaat hem opnieuw stuurt.

Met hostnetwerk, dat elke opzet op de pagina [Aangepaste sondes](/docs/probe/custom-probe) gebruikt, ontvangt de sonde traps op het eigen adres van de host. Zonder hostnetwerk publiceer je de UDP-poort, zodat traps de sonde kunnen bereiken:

```bash
docker run ... -p 162:162/udp oneuptime/probe
```

Buiten Docker heeft een poort onder 1024 verhoogde rechten nodig: draai de sonde daarmee, of zet `PROBE_SNMP_TRAP_RECEIVER_PORT` op een poort boven 1024 en stuur de traps van je apparaten daarheen. Een mislukte bind wordt gelogd en heeft nooit invloed op het pollen. De pagina van de sonde noemt een poort die ze niet kan openen, en de sonde probeert het elke 30 seconden opnieuw.

`probe-1`, de sonde die een zelf gehoste OneUptime met Docker Compose draait, gebruikt het eigen netwerk van de server en ontvangt traps op poort 162 daarvan. Houdt een ander programma op de server die poort bezet, stel dan `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162` in `config.env` in, voer `npm start` uit, en stuur de traps van je apparaten naar poort 1162. `GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false` zet haar trap-ontvanger uit.

Richt daarna de trapbestemming van je apparaten op de sonde; op Cisco IOS bijvoorbeeld:

```text
snmp-server host <probe-ip> traps version 2c <community>
```

### SNMPv3-traps en -informs

Een SNMPv3-trap is ondertekend, en meestal versleuteld, met de sleutels van een gebruiker, dus een sonde neemt er alleen een aan van een gebruiker die ze kent: de SNMPv3-inloggegevens van de apparaten die aan haar zijn toegewezen, en het standaard-inloggegevensprofiel van elke locatie waarvan ze de **Standaardsonde** is. De eigen SNMP-inloggegevens van elk apparaat, zijn inloggegevensprofiel en de standaard van zijn locatie tellen allemaal, dus een apparaat dat via v2c wordt gepold, kan zijn traps toch als de SNMPv3-gebruiker van de locatie sturen, en een apparaat dat nog niet is toegevoegd, kan zijn traps sturen als die van zijn locatie. Op de sonde stel je niets in:

1. Geef het apparaat, zijn inloggegevensprofiel of zijn locatie de SNMPv3-gebruiker waarmee het apparaat zijn traps stuurt: gebruikersnaam, beveiligingsniveau en de authenticatie- en privacyprotocollen met hun wachtwoordzinnen (zie [SNMP-inloggegevens en inloggegevensprofielen](#snmp-inloggegevens-en-inloggegevensprofielen)).
2. Richt de SNMPv3-traps van het apparaat op de sonde. Op Cisco IOS bijvoorbeeld:

   ```text
   snmp-server group TRAPS v3 priv
   snmp-server user san-monitor TRAPS v3 auth sha <auth-passphrase> priv aes 128 <priv-passphrase>
   snmp-server host <probe-ip> traps version 3 priv san-monitor
   ```

OneUptime geeft elke sonde elke dertig seconden haar SNMPv3-gebruikers, dus gewijzigde inloggegevens, een gewijzigd profiel of een apparaat dat naar een andere sonde gaat, gelden binnen een minuut, terwijl de ontvanger blijft luisteren. De inloggegevens blijven in rust versleuteld, net als bij het pollen, en de sonde houdt ze alleen in het geheugen en logt ze nooit.

Elke gebruiker komt met de adressen van de apparaten die hem dragen, en de sonde probeert eerst de gebruikers van de apparaten met het bronadres van een trap, dan de andere, hoogstens 64 gebruikers met dezelfde naam per trap. Een apparaat dat met zijn DNS-naam is toegevoegd, brengt het adres mee waarnaar zijn naam wordt omgezet, elke vijf minuten opnieuw opgezocht, zodat zijn gebruiker als eerste wordt geprobeerd, hoeveel apparaten zijn gebruikersnaam ook delen, zoals bij een gebruiker voor de hele vloot met een wachtwoordzin per locatie.

**Welke sleutels welke sonde bereiken.** Een sonde krijgt precies deze SNMPv3-gebruikers, en geen andere:

| Inloggegevens | Gegeven aan |
| --- | --- |
| De eigen SNMPv3-inloggegevens van een apparaat | De sonde waaraan het apparaat is toegewezen. |
| Het inloggegevensprofiel dat een apparaat noemt | De sonde waaraan het apparaat is toegewezen. |
| Het standaard-inloggegevensprofiel van een locatie | De sonde van elk apparaat op de locatie, en de eigen **Standaardsonde** van de locatie, al voordat er een apparaat op de locatie is toegevoegd. |

De overige inloggegevensprofielen van een project, de standaard van een andere locatie en de standaard van een locatie die haar sonde alleen van een bovenliggende locatie erft, bereiken geen enkele sonde. De gebruikers van het ene project bereiken nooit de sonde van een ander project. Een globale sonde krijgt de gebruikers van elk project dat haar gebruikt, elk met de projecten die hem hebben, en een trap die met een ervan is ondertekend, wordt alleen bewaard in een project waarvan de eigen inloggegevens hem hebben ondertekend: de apparaten van het ene project krijgen nooit de traps van een ander project, vanaf welk adres ze ook sturen.

De ontvanger neemt de protocollen aan die het pollen gebruikt: MD5-, SHA-1-, SHA-256- en SHA-512-authenticatie, en DES-, AES-128- en AES-256-privacy. Een trap moet binnenkomen met minstens de beveiliging waarvoor zijn gebruiker is ingesteld: traps van een authPriv-gebruiker worden geweigerd als ze ongeauthenticeerd of onversleuteld binnenkomen.

**Traps, informs en de engine-ID van de sonde.** Een trap wordt geauthenticeerd met de eigen SNMP-engine-ID van het apparaat, dus er valt niets in te stellen. Een inform wordt geauthenticeerd met de engine-ID van de sonde, die de meeste apparaten zelf vinden. Sommige hebben hem ingetypt nodig: voer op Cisco IOS `snmp-server engineID remote <probe-ip> <engine-id>` in voordat je de gebruiker aanmaakt. Open **Monitoren → Instellingen → Sondes** en kies de sonde: haar kaart **SNMP-traps** toont de engine-ID om te kopiëren. Die van een globale sonde staat daar in de kolom **SNMPv3-engine-ID** van de lijst **Globale sondes**, en op de pagina **Logboeken** van elk apparaat op die sonde. Hij wordt afgeleid van de ID van de sonde en blijft dus hetzelfde na herstarts, upgrades en tussen replica's van de sonde; stel `PROBE_SNMP_ENGINE_ID` in om een andere te kiezen.

Informs worden bevestigd, bij v2c en v3. Een inform die opnieuw wordt gestuurd omdat zijn bevestiging verloren ging, wordt opnieuw bevestigd en één keer vastgelegd.

**Het tijdvenster.** Net als `snmptrapd` van Net-SNMP weigert de ontvanger een trap waarvan de engine-boots en -tijd meer dan 150 seconden teruggaan ten opzichte van de laatste trap van het apparaat: een herhaalde of vertraagde kopie, of een apparaat dat opnieuw is opgestart zonder die herstart in zijn engine-boots te tellen. Een inform moet binnen 150 seconden van de eigen tijd van de sonde liggen.

**Geweigerde SNMPv3-traps** worden nooit doorgestuurd, en niets van wat ze bevatten wordt bewaard of gelogd: alleen waar ze vandaan kwamen, als welke gebruiker ze zijn gestuurd en waarom. De kaart **SNMP-traps** van de sonde toont die van de afgelopen dag, zoals ‘12 SNMPv3-traps van 10.20.0.5 zijn mislukt: onbekende gebruiker ‘san-monitor’’, elk met de apparaten waar ze vandaan kwamen, met links naar hun pagina's, en wat je moet veranderen. De kaart noemt alleen de apparaten die je mag lezen, dus wie de sonde mag lezen maar haar apparaten niet, ziet elke weigering onder haar adres. De pagina's **Overzicht** en **Logboeken** van een apparaat zeggen hetzelfde over de traps die van het apparaat kwamen: van zijn hostnaam, van een van zijn **Overige adressen** of van het adres waarnaar zijn DNS-naam wordt omgezet, dat OneUptime opzoekt terwijl het traps aan apparaten koppelt. Daar toont een inform die naar een andere engine-ID is gestuurd de engine-ID van de sonde erbij, om te kopiëren. Een trap die van dat adres als die gebruiker wordt aangenomen, wist het.

Een sonde die meerdere replica's draait, heeft in elke replica een trap-ontvanger, en elke replica ziet alleen de traps die haar bereiken. De kaart toont ze allemaal samen: de weigeringen van elke replica, over alle replica's geteld, wanneer een van hen voor het laatst een trap aannam, en waarom een replica niet kan luisteren, als dat zo is. Een replica die niet meer rapporteert, zoals een pod die is vervangen, valt binnen twee minuten weg.

Een globale sonde bedient veel projecten, dus heeft ze zo'n kaart niet. Wat ze weigert, wordt bij aankomst per project verdeeld, en elk project ziet alleen de weigeringen van de adressen van zijn eigen apparaten, ingetypt of omgezet uit hun DNS-namen, op de pagina's van die apparaten. Een weigering van een adres dat geen apparaat op de sonde heeft, of dat apparaten van meer dan één project hebben, hoe elk het ook heeft, wordt aan geen enkel project getoond: een DNS-naam die wordt omgezet naar een adres dat een apparaat van een ander project heeft, toont de weigering aan geen van beide. Een trap die is gestuurd als een gebruikersnaam die je project niet heeft, verschijnt als onbekende gebruiker, wat de sonde verder ook vond, want dat is wat je project zou veranderen.

| Reden | Wat te veranderen |
| --- | --- |
| Onbekende gebruiker | Geen apparaat op de sonde heeft een SNMPv3-gebruiker met die naam. Voeg hem toe aan de inloggegevens van het apparaat, zijn inloggegevensprofiel of de standaard van zijn locatie, of corrigeer de naam op het apparaat. |
| Verkeerde wachtwoordzin of verkeerd protocol voor authenticatie | Maak de wachtwoordzin en het protocol voor authenticatie van het apparaat gelijk aan die van OneUptime voor die gebruiker. |
| Verkeerde wachtwoordzin of verkeerd protocol voor privacy | Maak de wachtwoordzin en het protocol voor privacy van het apparaat gelijk aan die van OneUptime voor die gebruiker. |
| Buiten het tijdvenster | De engineklok van het apparaat is teruggegaan. Zijn traps worden weer aangenomen zodra het een herstart in zijn engine-boots telt. |
| Naar een andere engine-ID gestuurd | Een inform is naar een andere engine-ID dan die van de sonde gestuurd. Geef het apparaat de engine-ID van de sonde. |
| Minder beveiliging dan voor de gebruiker is ingesteld | Stel het beveiligingsniveau van de traps op het apparaat in op dat wat OneUptime voor de gebruiker heeft. |

In de trapgeschiedenis zegt een SNMPv3-trap wat er binnenkwam, naast zijn OID en zijn varbinds: versie 3, de gebruiker waarmee hij is geauthenticeerd, of hij ook versleuteld was en de engine-ID van het apparaat dat hem stuurde.

### Hoe traps aan monitors worden gekoppeld

Traps worden gekoppeld via de apparaatinventaris:

1. Een trap komt aan bij de ontvanger van een sonde, die tot een seconde op andere wacht en ze samen doorstuurt naar OneUptime, in de volgorde waarin hij ze ontving.
2. OneUptime zoekt de netwerkapparaten die aan die sonde zijn toegewezen en waarvan de hostnaam, of een van de **Overige adressen**, het bron-IP-adres van de trap is, of waarvan de DNS-naam naar dat adres wordt omgezet.
3. De trap wordt vastgelegd in de trapgeschiedenis van het apparaat, en elke netwerkapparaat-monitor op een passend apparaat beoordeelt hem tegen zijn criteria, meestal een filter **SNMP-trap ontvangen (trap-OID)**. Op een zelf gehoste server met telemetrie-inname uitgeschakeld (`DISABLE_TELEMETRY_INGESTION=true`) worden traps niet vastgelegd, maar de monitors beoordelen ze nog steeds en openen incidenten en waarschuwingen. Het logboek van een trap gaat net als elk ander logboek door de [drop-filters en scrub-regels](/docs/telemetry/drop-filters-and-scrub-rules) van het project en zijn [logboekpipelines](/docs/telemetry/log-pipelines); de monitors beoordelen de trap zelf, ook als zijn logboek wordt weggegooid.

Het koppelen gebeurt op adres, niet op inloggegevens, dus ook een apparaat met alleen ping kan v1- en v2c-traps ontvangen: een apparaat waarvoor je geen leesrechten hebt, kan ze nog steeds sturen. Een SNMPv3-trap heeft daarnaast de gebruiker nodig waarmee hij is ondertekend (zie [SNMPv3-traps en -informs](#snmpv3-traps-en-informs)), en wordt dan ook op zijn adres gekoppeld, en op wie hem heeft ondertekend als apparaten het adres delen. Registreer het apparaat met het adres waarvandaan het traps stuurt, of voeg dat adres toe aan zijn **Overige adressen** op zijn pagina **Instellingen**. Generieke SNMPv1-traps (coldStart, linkDown, linkUp enzovoort) worden omgezet naar hun standaard-SNMPv2-notificatie-OID's, dus linkDown past op trap-OID `1.3.6.1.6.3.1.1.5.3`, welke SNMP-versie ook.

Een apparaat dat met zijn DNS-naam is toegevoegd, wordt gekoppeld op het adres waarop zijn sonde het voor het laatst pollde, en op het adres waarnaar zijn naam wordt omgezet, dat OneUptime opzoekt met de eigen resolver van de server als geen apparaat het adres van de trap als hostnaam of onder zijn **Overige adressen** heeft. Het zoekt de namen van een sonde twee tegelijk op, zodat de rest van de server er nooit op wacht. Elk antwoord wordt vijf minuten bewaard en daarna op de achtergrond opnieuw opgezocht terwijl het nog geldt, en zolang DNS niet antwoordt, blijft het laatste antwoord tot een dag gelden. Een naam die geen antwoord krijgt, wordt na dertig seconden opnieuw gevraagd. Een trap die van een apparaat kan komen waarvan de naam nog geen antwoord heeft, wacht tot tien minuten op dat antwoord, en de traps na hem van hetzelfde adres wachten achter hem, zodat ze op volgorde worden geëvalueerd. Syslogberichten en flowrecords die de sonde doorstuurt, worden op dezelfde manier gekoppeld, maar wachten hoogstens vijf seconden; namen die dan nog geen antwoord hebben, worden verder omgezet voor wat erna komt.

**Apparaten die vanaf één adres sturen.** Sommige apparaten sturen hun traps vanaf een adres dat ze delen: blades vanaf het beheeradres van hun chassis, clusterleden vanaf een virtueel adres, apparaten achter een NAT. Een v1- of v2c-trap draagt niets anders dan dat adres, en gaat naar elk apparaat dat het heeft, dus een monitor van elk daarvan kan een incident openen. Een SNMPv3-trap is ondertekend, en gaat naar het apparaat waar hij vandaan kwam. Van de apparaten met zijn adres gaat hij alleen naar die van een project waarvan de inloggegevens hem hebben ondertekend, dan naar het apparaat waarvan de polls de engine-ID lezen waarvandaan hij is gestuurd, dan naar het apparaat dat de inloggegevens draagt die hem hebben ondertekend. Het **Overzicht** van een apparaat toont zijn eigen **SNMPv3-engine-ID** zodra een poll die leest, met welke SNMP-versie het apparaat ook wordt gepold: een SNMPv3-poll krijgt die van de agent van het apparaat, en een v1- of v2c-poll vraagt de agent om zijn `snmpEngineID` via de community van het apparaat of, als de SNMP-view van de community die weglaat, via SNMPv3-engine-discovery op het adres van het apparaat, waarvoor geen inloggegevens nodig zijn. Alleen de eigen poll van een apparaat stelt die in, nooit een trap. Geef dus elk apparaat zijn eigen SNMPv3-gebruiker, of laat zijn polls zijn engine-ID lezen: apparaten die de standaardgebruiker van een locatie delen, worden onderscheiden zodra ze op één na allemaal zijn gepold. Een trap die door niets wordt onderscheiden, gaat naar elk apparaat met het adres, zoals een v2c-trap.

**Een apparaat dat nog niet is toegevoegd.** Een trap van een adres dat van geen enkel apparaat is, wordt bewaard als afkomstig van een onbekende bron, en de pagina **Gebeurtenissen** van het netwerk vermeldt het adres onder **Stuurt syslog of SNMP-traps, nog geen apparaat**, of de trap nu een gebeurtenis is of een eigen trap van een leverancier die alleen in Logboeken staat. **Toevoegen als apparaat**, daar of bij zijn gebeurtenis, opent het formulier met het adres en de sonde al ingevuld. Op een eigen sonde van een project wordt elke zo'n trap bewaard. Op een globale sonde wordt alleen een SNMPv3-trap bewaard die met de inloggegevens van één project is ondertekend, in dat project, zolang het een apparaat op de sonde heeft of een locatie waarvan ze de standaardsonde is: een v1-, v2c- of niet-geauthenticeerde trap kan van iedereen zijn, en wordt nergens bewaard. Een trap die met het standaard-inloggegevensprofiel van een locatie is ondertekend, vult ook die locatie in, zodat het nieuwe apparaat door de standaardsonde van de locatie met dat profiel wordt gepold, net als zijn buren.

#### Voorbeeld: een incident openen bij linkDown

- **Filtertype**: SNMP-trap ontvangen (trap-OID)
- **Filtervoorwaarde**: Gelijk aan
- **Waarde**: `1.3.6.1.6.3.1.1.5.3`

Het filter biedt ook Bevat, Begint met en Eindigt op, dus één criterium kan een familie enterprise-traps op OID-prefix vangen.

#### Voorbeeld: gebeurtenissen onderscheiden die één trap-OID delen

Sommige leveranciers sturen elke gebeurtenis als dezelfde trap en zetten de gebeurtenis in een tekst-varbind: elke melding van een Sophos Firewall is `sfosNotification` (`1.3.6.1.4.1.2604.5.1.8.1.1`) met het bericht in `sfosTrapMessage` (`1.3.6.1.4.1.2604.5.1.8.1.2`). Combineer de twee in één criterium:

- **SNMP-trap ontvangen (trap-OID)**: Gelijk aan `1.3.6.1.4.1.2604.5.1.8.1.1`
- **Varbindwaarde van SNMP-trap**: varbind-OID `1.3.6.1.4.1.2604.5.1.8.1.2`, Bevat `IPSec`

Een negatief filter (Bevat niet, Niet gelijk aan, Is leeg) is alleen vervuld als geen enkele varbind binnen het bereik op zijn positieve vorm past. Laat de varbind-OID leeg om in elke varbind te zoeken die de trap meedraagt.

## Sjabloonvariabelen voor waarschuwingen

Incident- en waarschuwingssjablonen op een netwerkapparaat-monitor kunnen deze variabelen gebruiken:

| Variabele | Beschrijving |
| --- | --- |
| `{{isOnline}}` | Of het apparaat bereikbaar is via ping of SNMP (true of false) |
| `{{responseTimeInMs}}` | De tijd van de SNMP-walk in milliseconden |
| `{{failureCause}}` | De foutmelding als de SNMP-walk mislukte |
| `{{isTimeout}}` | Of er bij de SNMP-walk een time-out optrad (true of false) |
| `{{oidResponses}}` | De OID-antwoorden, als array |
| `{{OID_NAME}}` | De waarde van één OID, op naam: `{{sysUpTime}}` |
| `{{sysName}}` | De apparaatnaam uit de SNMP-systeemgroep |
| `{{sysDescr}}` | De apparaatbeschrijving uit de SNMP-systeemgroep |
| `{{sysObjectId}}` | De enterprise-OID van de leverancier (de vingerafdruk van het apparaat) |
| `{{sysLocation}}` | De apparaatlocatie uit de SNMP-systeemgroep |
| `{{downInterfaces}}` | De interfaces die administratief aan maar operationeel uitgevallen zijn, elk met `name`, `alias` en `interfaceIndex` |
| `{{interfacesTotal}}` | Hoeveel interfaces er zijn gewalkt |
| `{{interfacesUp}}` | Interfaces die administratief en operationeel aan zijn |
| `{{interfacesDown}}` | Interfaces die administratief aan maar operationeel uitgevallen zijn |
| `{{interfaceWalkFailure}}` | De foutmelding als de interfacewalk mislukte |
| `{{trapOid}}` | De trap-OID, bij controles die een trap heeft aangestuurd |
| `{{trapSourceIp}}` | Het adres waar de trap vandaan kwam, bij controles die een trap heeft aangestuurd |
| `{{trapVarbinds}}` | De varbinds die de trap meedroeg, elk met `oid` en `value` |
| `{{trapInterface}}` | De interface waar een trap over gaat: de naam die hij meegeeft, of die de walk van het apparaat voor de index vastlegde |
| `{{trapAlarmCounter}}` / `{{trapAlarmDirection}}` | Bij een RMON-alarm (een MDS-port-monitoralarm) de teller die zijn drempel overschreed, en `rising` of `falling` |
| `{{trapAlarmValue}}` / `{{trapAlarmThreshold}}` | Bij een RMON-alarm de waarde van de teller en de overschreden drempel |
| `{{tables.<key>.rowCount}}` | De gewalkte rijen in een [SNMP-tabel](#snmp-tabellen), op haar sleutel: `{{tables.ipsec_tunnels.rowCount}}` |
| `{{tables.<key>.unhealthyRowCount}}` / `{{tables.<key>.unhealthyRows}}` | De rijen met een status buiten hun gezonde waarden, elk met `name`, `index` en `values.<column>` |
| `{{tables.<key>.rows}}` | Elke rij (tot 50), elk met `name`, `index` en `values.<column>`, met kolomnamen in kleine letters en spaties als `_` |
| `{{snmpTable}}` / `{{snmpTableRow}}` | Bij een waarschuwing per rij (Row `*`), de tabel en de rij waar het om gaat |

`{{isOnline}}` wordt bij elke poll ingevuld. Elke andere variabele komt uit de SNMP-walk, dus bij een poll met alleen ping zijn ze allemaal leeg: schrijf sjablonen die beginnen met `{{isOnline}}` en de naam van het apparaat als het bereik van een beleid apparaten zonder inloggegevens kan bevatten. De interface- en systeemvariabelen hebben ook de interfacewalk aan nodig, en de trapvariabelen worden alleen gezet als een trap de controle aanstuurde. Een incidenttitel zoals deze:

```text
{{downInterfaces.0.name}} on {{sysName}} is down
```

leest als "Gi0/1 on core-switch-01 is down". [Sjablonen voor incidenten en waarschuwingen](/docs/monitor/incident-alert-templating) legt sjablonen in het algemeen uit.

## Netwerktopologie

**Netwerk → Topologie → Apparaattopologie** is een live kaart van je netwerk, opgebouwd uit de LLDP-buren die interfacewalks verzamelen, aangevuld met CDP in Cisco-omgevingen. Beheerde apparaten zijn gevuld en onbeheerde LLDP-peers zijn hol; de kleur van een knooppunt is de status van zijn apparaat, en klikken op een beheerd apparaat opent het.

Om de kaart te laten vollopen:

- Geef de apparaten SNMP-inloggegevens. Burentabellen komen uit de walk, dus een apparaat met alleen ping verschijnt op de kaart maar meldt geen eigen buren.
- Houd **Walk Interfaces** aan in de pollinstellingen van de apparaten: de burentabellen worden samen met de interfaces gewalkt.
- Zet LLDP aan, of CDP op Cisco-apparaten, op de apparaten zelf.
- Verbind op een Meraki-netwerk het dashboard. Een [Meraki-verbinding](/docs/monitor/network-traffic#cisco-meraki-zonder-netflow) tekent de kabels die Meraki kent, ook die van een MX die alleen op ping antwoordt.

Klik op een onbeheerde peer en **Toevoegen aan bewaking** registreert hem als door een sonde gepold apparaat. Hij neemt de sonde waarover zijn buren het eens zijn, dus hij wordt vanaf zijn eerste poll gepingd, en je kunt later inloggegevens toevoegen als hij SNMP blijkt te hebben.

### Vormen en pictogrammen voor apparaatrollen

Elke apparaatrol heeft een vorm en kan een pictogram erin hebben, allebei ingesteld onder **Netwerk → Instellingen → Apparaatrollen**. De vorm zegt waar een apparaat in het netwerk zit en het pictogram wat het is, zodat rollen met dezelfde vorm, zoals een printer, een kiosk en een kassa, in één oogopslag te onderscheiden zijn.

Kies een pictogram uit de 29 die OneUptime tekent: **Op de kaart** toont de rol zoals de kaart hem zal tekenen, en **Pictogram verwijderen** laat de rol alleen zijn vorm. Een nieuwe rol begint met het pictogram dat zijn naam suggereert, dus "Lobby Kiosk" begint met de kiosk. De ingebouwde rollen hebben pictogrammen, en rollen die er al waren vóór de pictogrammen kregen het pictogram dat hun naam suggereert, als die er een suggereert.

De kaart tekent het pictogram zodra je ver genoeg inzoomt om namen te lezen, in plaats van de aantallen interfaces, die in de tooltip en het zijpaneel blijven. Het pictogram staat ook in de legenda, de PDF-export, de apparaatlijst en de pagina's van elk apparaat. Pictogrammen worden door OneUptime getekend, niet geüpload, dus ze krijgen de statuskleur van het apparaat, blijven bij elke zoom scherp en worden afgedrukt zoals ze worden getoond.

Via de API neemt het veld `topologyIcon` van een rol een van deze sleutels aan: `router`, `switch`, `firewall`, `wireless-access-point`, `load-balancer`, `modem`, `cellular`, `internet`, `cloud`, `server`, `virtual-machine`, `storage`, `desktop`, `laptop`, `mobile-phone`, `tablet`, `ip-phone`, `printer`, `camera`, `display`, `speaker`, `barcode-scanner`, `pos-terminal`, `kiosk`, `ups`, `power`, `sensor`, `iot-device` en `door-access`. Hoofdletters maken niet uit, een lege waarde verwijdert het pictogram en elke andere waarde wordt geweigerd.

### Gedetecteerde apparaten

**Netwerk → Topologie → Gedetecteerde apparaten** toont elk apparaat dat je switches, routers en netwerkcontrollers hebben gezien, bewaakt of niet. De lijst opent op **Niet bewaakt**, de apparaten waarover je nog moet beslissen; **Bewaakt**, **Verborgen op kaart** en **Alle** tonen de rest. De knop **Gedetecteerde apparaten** op de kaart opent hem en zegt hoeveel apparaten niet bewaakt worden; op de kaart van een locatie opent hij de lijst van die locatie. De **Naam** van een apparaat is de classificatie die je het met **Classificatie bewerken** gaf, anders zijn hostnaam, IP-adres of MAC-adres, nooit zijn fabrikant. Daarnaast staan **IP-adres**, **MAC-adres**, **Leverancier**, **Gezien op** (de switch, zijn poort en het VLAN), **Laatst gezien** en **Status**: **Bewaakt**, met een link naar het apparaat, **Alleen gedetecteerd**, **Verborgen op kaart** of **Niet recent gezien**. De zoekfunctie vindt een apparaat op naam, IP-adres, leverancier of MAC-adres, met of zonder scheidingstekens. **Laatst gezien** zegt wanneer een apparaat er voor het laatst was.

Selecteer apparaten, of elk apparaat dat bij de zoekopdracht past, en dan:

- **Toevoegen aan bewaking** importeert ze zoals de hosts van een scan worden geïmporteerd (zie [Importeren wat een scan heeft gevonden](#importeren-wat-een-scan-heeft-gevonden)), met dezelfde keuzes: hoe vaak ze worden gecontroleerd en of elk een monitor uit een monitorsjabloon krijgt. Een **Apparaatrol** zegt wat ze zijn, en een **Profiel voor SNMP-inloggegevens** loopt ze door; zonder profiel wordt een apparaat gepingd, en doorlopen met het standaardprofiel van zijn locatie als de locatie er een heeft. Elk apparaat komt op de locatie waar het gezien is, houdt het MAC-adres waarmee het gezien is, en wordt gepold door de sonde van de switch die het zag. Een apparaat dat al is toegevoegd maar nog geen monitor heeft, krijgt er een uit het gekozen sjabloon, en verder verandert er niets aan: het venster noemt de nieuwe apparaten en de apparaten die een monitor krijgen apart, en opent op **Een monitor per apparaat** als alle geselecteerde apparaten al zijn toegevoegd. Een apparaat dat al een monitor heeft, blijft erbuiten, net als een apparaat dat nog geen IP-adres heeft, totdat de ARP-tabel van een router of een netwerkcontroller er een meldt: het venster noemt ze allebei, met de reden. Niets wordt twee keer toegevoegd: een apparaat waarvan het MAC-adres al bij een apparaat in het project hoort, of waarvan het IP-adres al bij een apparaat op zijn locatie hoort, toont **Al toegevoegd**. De import draait op de server, dus je kunt het venster sluiten: de lijst toont de import tot hij klaar is.
- **Verbergen op kaart** haalt ze na je bevestiging voor iedereen in het project van de topologiekaart. Er wordt niets verwijderd, en een bewaakt apparaat wordt nooit verborgen: de kaart tekent het als het apparaat dat het is, en de bewaking ervan verandert niet. **Op kaart tonen** zet ze terug, en **Tonen**, naast het aantal verborgen knooppunten van de kaart, toont alle verborgen knooppunten van het project in één keer weer.

De eigen knoppen van een rij doen hetzelfde voor één apparaat. Op de kaart staat het IP-adres van een knooppunt onder zijn naam, en de zoekfunctie vindt een knooppunt ook op zijn IP-adres of MAC-adres, hoe een switch het ook schreef. Klik op de kaart op een gedetecteerd apparaat en het paneel biedt **Toevoegen aan bewaking**, dat het op dezelfde manier toevoegt, naast **Verbergen op kaart**.

Een apparaat dat 30 dagen niet is gezien, wordt uit de lijst en van de kaart verwijderd, tenzij het wordt bewaakt, geclassificeerd is of door iemand is toegevoegd of gewijzigd. De regel onder de lijst zegt hoelang apparaten blijven; Projecteigenaren en Projectbeheerders wijzigen dat onder **Meer instellingen → Niet-geziene apparaten → Verwijderen na**: 7, 14, 30, 60, 90, 180 of 365 dagen, of **Nooit**. De lijst wordt elk uur gecontroleerd, en niets wat een switch of controller zag, wordt verwijderd zolang die niets meldt. Een verwijderd apparaat dat weer wordt gezien, komt terug als nieuw en staat op de kaart, ook als het eerder verborgen was. Verwijderde apparaten blijven 30 dagen in de database en worden daarna voorgoed verwijderd, op elke installatie, ook op een zelf gehoste.

### De indeling kiezen waarmee de kaart opent

**Map options → Arrange the map** deelt de kaart in als **Automatisch**, **By network layer**, **Concentric**, **Hub and spoke** of **Parent and child**. De kaart opent met de indeling die als **Standaard** is gemarkeerd: **Automatisch** voor alle apparaten en **By network layer** voor een locatie, tenzij je project een indeling voor iedereen heeft gekozen. Iedereen kan tijdens het bekijken van indeling wisselen; de volgende keer opent de kaart weer met de standaard.

Projecteigenaren en Projectbeheerders kiezen de standaard: wissel naar een indeling en selecteer **Make default for everyone**. Daarna opent elke weergave van de apparaatkaart ermee: **Apparaattopologie**, een locatie op de **Kaart**, en het tabblad **Netwerk** van **Topologie**. Op de standaardindeling zet **Clear default** elke kaart terug op haar eigen standaard. Versleepte posities worden per indeling in je browser opgeslagen, zodat de kaart opent met de schikking die je in die indeling hebt gemaakt.

### Je weg vinden in een groot netwerk

In de indeling **Parent and child** tekent een apparaat met zes of meer apparaten waaronder niets meer hangt die apparaten als een compact raster eronder in plaats van als één lange rij, verbonden met rechthoekige lijnen die geen apparaat of naam kruisen. De indeling kiest de rastervorm waarmee de hele kaart het grootst op het scherm past.

Een apparaat waaronder iets hangt, heeft onder zijn naam een knop `−`: selecteer die om de tak samen te vouwen tot het apparaat en het aantal apparaten dat erin zit, zoals `+24`, en selecteer het aantal om de tak weer uit te vouwen. **Alle takken samenvouwen** en **Alle takken uitvouwen**, naast de zoomknoppen, vouwen de kaart samen tot de hoofdlijnen en weer open. Je browser onthoudt samengevouwen takken per locatie.

Om één tak apart te bekijken, klik je op het apparaat en selecteer je **Alleen deze tak tonen**. De kaart toont dan dat apparaat en alles eronder, met bovenaan het pad vanaf de top van het netwerk: selecteer een stap om de weergave uit te breiden tot de tak van dat apparaat, of **Hele kaart tonen** om alles weer te zien.

De zoekfunctie verplaatst de kaart naar de apparaten die worden gevonden. De pijlen naast het aantal overeenkomsten, of Enter in het zoekvak, gaan om de beurt naar elke overeenkomst en geven die een ring. In de indeling **Parent and child** blijft het pad vanaf de top van het netwerk naar elke overeenkomst gemarkeerd, en een overeenkomst in een samengevouwen tak wordt ook meegeteld, met een knop die de takken opent waarin die zit.

Zodra je apparaten hebt versleept, wisselt een schakelaar boven aan de kaart tussen **Aangepaste indeling · 2 verplaatst** en **Oorspronkelijke indeling**: de oorspronkelijke indeling is de kaart zoals OneUptime die indeelt, en je aangepaste indeling blijft bewaard tot je terugschakelt. **Reset layout** verwijdert die.

### De kaart als pdf exporteren

**PDF exporteren**, bovenaan de kaart, downloadt de kaart die je bekijkt als een pdf die je aan een assessment, een wijzigingsverzoek of een incidentreview kunt toevoegen, of offline kunt lezen. Elke weergave van de apparaatkaart heeft het: **Apparaattopologie**, een locatie op de **Kaart**, en het tabblad **Netwerk** van **Topologie**.

De pdf bevat:

- De hele kaart, niet alleen het deel op het scherm, in vectoren getekend zodat hij bij elke zoom scherp blijft. Elk apparaat heeft zijn naam, de vorm van zijn type met het pictogram van zijn rol erin, en de kleur van zijn status (Up, Down of Unknown). Elke verbinding is in haar toestand getekend, en apparaten zonder verbindingen zijn gegroepeerd onder **Not linked to anything**.
- Jouw weergave ervan: de indeling die je koos, de apparaten die je versleepte, en je filters — verborgen knooppunttypen, de endpoint-VLAN, een gezondheidsfilter of een zoekopdracht, die de apparaten die niet passen vervaagt. De koptekst zegt welke filters aan stonden.
- De legenda, en een koptekst met het project, de locatie en het tijdstip van de export.
- Twee tabellen: elk apparaat (type, soort, status, leverancier en model, adres, interfaces en aantal verbindingen), en elke verbinding (de poort aan elk uiteinde, haar toestand, haar benutting en hoe ze is gevonden).

Een kleine locatie past op één A4-pagina. Een groter netwerk krijgt een grotere eerste pagina, zodat apparaatnamen leesbaar blijven als je inzoomt, en de tabellen volgen op A4-pagina's. De pdf is altijd licht, welk thema je ook gebruikt, en wordt in je browser gemaakt van de kaart op het scherm. De tekst is in het Engels: namen in schriften die het ingebouwde lettertype niet kan tekenen, zoals Chinees, Japans of Cyrillisch, worden vervangen, en de pdf zegt dat.

### Ping en traceroute vanaf de kaart

Klikken op een beheerd apparaat op de kaart opent zijn zijpaneel, en de sectie **Connectiviteit** van het paneel beantwoordt de twee vragen die meestal volgen op "is het bereikbaar?": hoe is het gegaan, en kan ik het nu bereiken.

- **Round-trip time, past hour** is een kleine grafiek van de ping-rondetijd van het apparaat uit zijn eigen polls, met de huidige, gemiddelde en piekwaarde eronder en het slechtste pakketverlies van het uur ernaast. **Metrieken openen** opent de pagina **Metrieken** van het apparaat. Een apparaat dat het laatste uur niet is gepingd, toont **No ping data in the last hour.**
- **Ping** stuurt vijf ICMP-echoverzoeken naar het apparaat en meldt of het antwoordde, de minimale, gemiddelde en maximale rondetijd, de jitter en het pakketverlies. Een apparaat dat op een deel ervan antwoordt, wordt als bereikbaar gemeld, met pakketverlies.
- **Traceroute** meldt het pad van de sonde naar het apparaat hop voor hop — het hopnummer, de host die antwoordde en zijn rondetijd —, met hops zonder antwoord gemarkeerd als `* * *` en, als de route het apparaat niet bereikte, de hop waarop ze brak.

Beide draaien vanaf de toegewezen sonde van het apparaat, niet vanaf de OneUptime-server, dus het antwoord is het zicht vanaf de plek waar het apparaat echt gemonitord wordt. De sonde pakt het verzoek binnen ongeveer tien seconden op en het resultaat verschijnt zodra ze terugmeldt. Als de sonde na twee minuten niet heeft geantwoord, zegt het paneel dat en stelt het voor te controleren of de sonde online is en een versie draait die diagnostiek ondersteunt. Een apparaat zonder sonde toont in plaats van de knoppen een notitie die naar zijn pagina **Instellingen** verwijst. Een diagnose uitvoeren vereist het recht **Create Network Device Diagnostic**, dat Projectleden hebben; zonder dat recht zijn de knoppen verborgen, maar wordt de rondetijdgrafiek nog steeds getoond.

Resultaten worden twee dagen bewaard en daarna verwijderd. Dezelfde hulpmiddelen staan op het overzicht van het apparaat, op de kaart **Connectiviteit** direct onder zijn status en zijn openstaande incidenten en waarschuwingen, voor als je bij het apparaat uitkomt in plaats van bij de kaart. **Ping** en **Traceroute** staan in de kop van de kaart, en naast de rondetijdgrafiek toont **Laatste controle** de laatste ping of traceroute van het apparaat in het afgelopen uur, van jou of van een teamgenoot: hoe lang geleden die liep, wie die uitvoerde en wat die vond. Een controle die nog op haar sonde wacht, wordt opgepakt zodra de pagina opent, en het resultaat verschijnt zodra de sonde terugmeldt. Zonder het recht zijn de knoppen verborgen, maar wordt de laatste controle nog steeds getoond.

### Apparaten met alleen ping en hun switchpoort

Een kassa, een handset, een kiosk of een camera spreekt LLDP noch CDP, dus niets wat het meldt, kan het op de kaart plaatsen. Zijn switch weet het wel: elke gewalkte switch meldt zijn forwardingtabel, welk MAC-adres hij op welke poort heeft geleerd, en de kaart gebruikt dat om de kabel van het apparaat te tekenen, van de switch naar het eigen knooppunt van het apparaat, met de poort en VLAN waarop het is geleerd. De verbinding wordt telkens bij het laden van de kaart uit de laatste walk afgeleid, dus als het apparaat naar een andere poort of switch gaat, volgt de kaart bij de volgende poll.

Daarvoor moet de kaart weten welk geleerd MAC-adres dat van het apparaat is. Er zijn twee manieren, en je hebt zelden een van beide met de hand nodig:

- Vanuit een ARP-tabel: als een router op de locatie, of een gewalkt apparaat waarvan de walk een ARP-tabel teruggeeft, **Collect Connected Endpoints** aan heeft, koppelt de tabel elk adres aan een MAC-adres, en een geregistreerd apparaat waarvan de hostnaam dat adres is, krijgt zijn **MAC-adres** ingevuld. Een MAC-adres dat zo is geleerd, wordt gecorrigeerd als een latere walk het adres aan een ander MAC-adres koppelt; een MAC-adres dat jij hebt getypt, wordt nooit aangeraakt. Apparaten die op IP-adres zijn geregistreerd, zoals discovery ze importeert, hebben verder niets nodig.
- Door het te typen: stel **MAC-adres** in op het apparaat, op zijn pagina **Instellingen** of op de overzichtskaart, als zijn hostnaam een DNS-naam is of er op de locatie geen router wordt gewalkt. Elke gangbare schrijfwijze wordt geaccepteerd.

De switch waaraan het apparaat hangt, heeft ook **Collect Connected Endpoints** aan nodig: daar komt de poort vandaan. Adressen worden binnen de locatie van het apparaat gekoppeld, aangezien elk filiaal een `10.0.0.5` heeft; een MAC-adres past ongeacht de locatie.

Een [Meraki-verbinding](/docs/monitor/network-traffic#cisco-meraki-zonder-netflow) doet dit allemaal zonder dat er iets aan hoeft. De clientlijst van Meraki vertelt op welke switch en poort elke client zit, dus een apparaat wordt geplaatst zodra die switch hier een netwerkapparaat is, op dezelfde locatie. De lijst geeft het apparaat ook zijn MAC-adres, en wat Meraki een client noemt, is de naam van het apparaat onder **Gedetecteerde apparaten** en op de kaart, tenzij je het een eigen classificatie geeft. Ze wordt elke twee uur gelezen, dus een nieuw apparaat kan er zo lang over doen om te verschijnen. Zolang Meraki een client meldt, gaat zijn poort voor op een doorlopen forwarding-tabel, omdat Meraki een toegangspoort van een uplink kan onderscheiden. Een wifi-client wordt alleen op zijn access point geplaatst als hij hier een apparaat is: de telefoons op een gastennetwerk blijven van de kaart.

Het overzicht van het apparaat heeft een kaart **Verbonden met** die de switch, de poort en de VLAN noemt. Een switch, router of firewall die zijn buren via LLDP of CDP meldt, toont die daar in plaats daarvan: zijn eigen poort, de buur (een link als het hier een apparaat is) en de poort aan de andere kant, met **Open de kaart** ernaast. Op de kaart toont het zijpaneel van het apparaat hetzelfde onder **Verbonden met**, en het paneel van de verbinding zegt dat ze is geleerd uit de forwardingtabel van de switch. De Parent-Child-weergave tekent het apparaat onder zijn switch. Een verbinding die je met de hand onder **Apparaatkoppelingen** voor hetzelfde paar hebt getekend, gaat op in de geleerde in plaats van haar te verdubbelen: de geleerde poort vervangt een verkeerd getypte, en een ouder die je op de handgetekende verbinding hebt ingesteld, blijft behouden.

![Parent-Child-topologieweergave die een kassa met alleen ping onder zijn switch tekent via een geleerde verbinding](/docs/static/images/NetworkTopologyLearnedLink.png)

![Het paneel van de verbinding legt uit dat de switch het MAC-adres van het apparaat op poort Gi0/4 heeft geleerd](/docs/static/images/NetworkTopologyLearnedLinkDrawer.png)

![De kaart Connected to op de overzichtspagina van een apparaat noemt de switch, de poort en de VLAN](/docs/static/images/NetworkDeviceConnectedToCard.png)

## Aanbevolen werkwijzen

- **Registreer alles, voeg inloggegevens toe waar je kunt.** Een apparaat zonder SNMP-inloggegevens heeft nog steeds een status, een locatie en een plek op de kaart, dus laat niets weg terwijl je naar een community string zoekt.
- **Stel standaarden voor monitoring in op je locaties.** Een standaardsonde en een standaard-inloggegevensprofiel per locatie betekenen dat een nieuw apparaat met alleen zijn adres kan worden toegevoegd, en dat het wijzigen van inloggegevens voor een hele locatie één bewerking is.
- **Geef de voorkeur aan inloggegevensprofielen boven inloggegevens per apparaat, en aan SNMPv3 boven v2c.** Een community string wijzigen raakt dan één profiel in plaats van honderden apparaten, en v3 voegt authenticatie en versleuteling toe.
- **Ontdek, importeer dan.** Een discovery-scan is sneller en minder foutgevoelig dan apparaten met de hand toevoegen, en alles wat hij vindt, wordt gepolld vanaf het moment dat het is geïmporteerd.
- **Leg de waarschuwingen van een vloot vast als beleid.** Een beleid dekt de apparaten die je nog gaat ontdekken én die je al hebt; met de hand gebouwde monitors dekken alleen de apparaten die je had.
- **Registreer apparaten met het adres waarvandaan ze traps sturen**, of zet dat adres onder **Overige adressen**: traps worden op bron-IP gekoppeld.
- **Houd het walken van interfaces aan voor switches en routers, en zet Collect Connected Endpoints aan op de switches en de router van elke locatie.** De interfacewalk voedt interfacewaarschuwingen, benutting en de kaart; de endpointwalks plaatsen elk apparaat met alleen ping op de poort waarin het is gestoken.
- **Bewaar de override met gekoppelde monitor voor apparatuur die geen sonde kan bereiken.** Hij zet het pollen uit, en daarmee de interfaces, de inventaris en de eigen metrieken van het apparaat.

## Problemen oplossen

:::details Een apparaat blijft In behandeling
Een apparaat toont **In behandeling** zolang er nog niets over is gerapporteerd. Lees de toevoeging naast de status:

- **Pollen uit**: zet **Polling Enabled** weer aan. Tot je dat doet, pollt niets het apparaat.
- **Geen sonde**: wijs een sonde toe. Tot je dat doet, pollt niets het apparaat.
- **Geen monitor**: het apparaat staat op de [override met gekoppelde monitor](#de-override-met-gekoppelde-monitor) zonder dat er iets is gekoppeld. Koppel een monitor, of gebruik **Switch to Probe Polling** om zijn sonde het te laten pingen.
- Helemaal geen toevoeging: het apparaat heeft een sonde en wacht op zijn eerste poll. Bij een grote vloot deelt een sonde per cyclus een beperkt aantal apparaten uit, dus de eerste poll kan langer duren dan het interval van het apparaat.

Een apparaat dat alleen wordt gepingd, blijft ook In behandeling wanneer zijn sonde geen pings kan versturen en het apparaat ook niet antwoordt op TCP-poort `80`. De pagina van de sonde zegt onder **Zelfcontroles** of ze het kan, en waarom niet.

Als een apparaat met alleen ping urenlang In behandeling blijft terwijl apparaten met inloggegevens op dezelfde sonde in orde zijn, controleer dan de versie van die sonde. Een sonde van vóór het pollen met ping eerst kan een apparaat niet pingen, en haar een apparaat zonder inloggegevens geven, zou haar laten walken met een standaardcommunity en een gezond apparaat als Down laten melden. Daarom houdt de server apparaten met alleen ping achter voor een oude sonde en logt hij één waarschuwing per batch met de naam van de sonde en hoeveel apparaten hij achterhield. Die apparaten blijven In behandeling, zichtbaar wachtend en nooit ten onrechte Down, tot de sonde is bijgewerkt; dan rapporteren ze bij de volgende cyclus zonder dat er verder iets hoeft te gebeuren.
:::

:::details Een apparaat is Up maar gemarkeerd met "SNMP failing"
Het apparaat antwoordt op ping en zijn SNMP-walk niet. In volgorde van waarschijnlijkheid:

- De inloggegevens zijn onjuist of zijn gewijzigd. Controleer de [keten van inloggegevens](#snmp-inloggegevens-en-inloggegevensprofielen): de eigen inloggegevens van het apparaat gaan voor zijn profiel, dat voor dat van zijn locatie gaat.
- SNMP is niet ingeschakeld op het apparaat, of de agent is gestopt.
- Een ACL of firewall blokkeert UDP 161 vanaf de sonde.
- Bij v3 komen de gebruikersnaam, het authenticatieprotocol of de sleutel, het privacyprotocol of de sleutel, of het beveiligingsniveau niet overeen met het apparaat.

Het apparaat houdt intussen zijn laatste interfaces en inventaris: die zijn bevroren, niet gewist, en dat is precies wat de markering je vertelt.
:::

:::details De kolom Interfaces toont "No SNMP"
Het apparaat is gepolld en er is geen walk geprobeerd, omdat nergens in zijn keten bruikbare inloggegevens zijn gevonden. Voeg inloggegevens toe op het apparaat, laat het naar een inloggegevensprofiel verwijzen, of stel een standaardprofiel in op zijn locatie. Het is een normale toestand voor een telefoon, een camera of een PDU: niet elk apparaat hoeft gewalkt te worden.
:::

:::details Interfaces verschijnen niet op een apparaat met inloggegevens
- Controleer of **Walk Interfaces** aan staat in de pollinstellingen van het apparaat.
- Controleer de sjabloonvariabele `{{interfaceWalkFailure}}` en de logs van de monitor: het apparaat beperkt misschien de IF-MIB-subboom voor je inloggegevens.
:::

:::details Een apparaat met alleen ping is niet aan zijn switch gekoppeld
De kaart tekent de kabel van een apparaat met alleen ping uit de forwardingtabel van zijn switch, en daarvoor moeten drie dingen kloppen:

- De switch verzamelt endpoints: **Collect Connected Endpoints** aan in zijn pollinstellingen, met inloggegevens waarmee de walk slaagt. Het overzicht van het apparaat toont een kaart **Verbonden met** zodra een switch het heeft geleerd.
- Het MAC-adres van het apparaat is bekend: zijn **MAC-adres** is ingesteld, of een router op de locatie verzamelt endpoints en de hostnaam van het apparaat is het adres dat de ARP-tabel van die router koppelt. Een apparaat dat op DNS-naam is geregistreerd zonder MAC-adres, kan niet worden gekoppeld, dus typ het MAC-adres in.
- Dezelfde locatie: een adres wordt alleen gekoppeld aan een apparaat in dezelfde locatie als de switch die het leerde. Een apparaat zonder locatie wordt alleen op adres gekoppeld als die switch ook geen locatie heeft; als de switch in een locatie zit, zet het apparaat dan in dezelfde. Een MAC-adres past ongeacht de locatie.

De zijbalk van het apparaat op de kaart vertelt welke hiervan ontbreekt. Op een Meraki-netwerk neemt de clientlijst van Meraki de eerste twee over: controleer of de switch hier een netwerkapparaat is, op dezelfde locatie, en reken op twee uur voordat een nieuw apparaat verschijnt.

Als het apparaat achter een onbeheerde switch of een hub zit, leert de beheerde switch elk MAC-adres daarachter op één poort, en dat is de poort die de kaart tekent: de fysieke werkelijkheid zoals de beheerde switch haar ziet.
:::

:::details Maar een deel van de ontdekte apparaten is geïmporteerd
Een import vanuit **Resultaten bekijken** beantwoordt dit in zijn laatste stap: elke host die hij niet importeerde en elk apparaat dat hij zonder zijn monitor importeerde, staat onder de reden, en een nieuwe poging probeert alleen de mislukte hosts opnieuw. Om hem later te zien, klik je bij de scan op **Resultaten bekijken** en daarna op **Resultaten bekijken**.

Voor een auto-importregel beantwoordt het rapport van de run dit, in het dialoogvenster dat opent als een run klaar is, niet in een log. Een run die stopte bij zijn batchlimiet, zegt dat en noemt wat er nog over is: druk opnieuw op **Regel uitvoeren** en hij gaat verder waar hij stopte. Een run die klaar is maar minder hosts claimde dan je verwachtte, zegt waar de rest bleef: tegengehouden door een uitsluitingsregel, al geregistreerd op dat adres, of niet passend op de criteria van de regel.

Als de apparaten er allemaal zijn maar de monitors niet: apparaten en monitors zijn apart werk, dus een regel die zijn monitorsjabloon kreeg nadat zijn apparaten waren geïmporteerd, meldt geen geïmporteerde apparaten en alleen gemaakte monitors. Dat is de regel die precies het werk doet dat er nog lag, geen mislukte import; zie [Automatisch importeren met auto-importregels](#automatisch-importeren-met-auto-importregels).
:::

:::details Een SNMP-tabel toont geen rijen
- Het apparaat gaf niets terug onder die kolom-OID's. Walk er een vanuit het netwerk van de sonde (`snmpwalk -v2c -c <community> <device> <column OID>`): een kolom die het apparaat niet implementeert, heeft geen rijen.
- De SNMP-view die je inloggegevens gebruiken, bevat die subboom misschien niet; een beperkte v3-gebruiker ziet vaak alleen de systeemgroep en IF-MIB.
- De tunnelstatus van Sophos vereist SFOS v20 of later; de clienttellingen van Cambium staan op 0 vóór firmware 6.5.3.
- Een wifi-tabel blijft leeg tot SNMP is ingeschakeld waar de leverancier het instelt (zie [Ondersteunde wifi-leveranciers](#ondersteunde-wifi-leveranciers)); Juniper Mist-access points en de AOS 10-access points van Aruba Central antwoorden helemaal niet op SNMP.
- Een tabel die onder **Waiting for the first walk** staat, is nog niet gewalkt; ze verschijnt na de volgende geslaagde SNMP-poll van het apparaat.
:::

:::details De kaart Transceivers verschijnt niet
- Het apparaat meldt geen optics, of geen die het via SNMP beschikbaar stelt. Walk ENTITY-SENSOR-MIB vanuit het netwerk van de sonde (`snmpwalk -v2c -c <community> <device> 1.3.6.1.2.1.99.1.1.1.1`): geen rijen betekent dat de agent sensoren niet op die manier meldt.
- **Walk Interfaces** staat uit in de pollinstellingen van het apparaat: transceivers worden met de interfacewalk gelezen en gekoppeld aan de poorten die hij vindt.
- De SNMP-view die je inloggegevens gebruiken, bevat misschien ENTITY-MIB of de transceivertabel van de leverancier niet; een beperkte v3-gebruiker ziet vaak alleen de systeemgroep en IF-MIB.
- Een Cambium cnMatrix-switch meldt zijn transceivers vanaf firmware 4.5.
:::

:::details Traps komen niet aan
- Publiceer en sta UDP 162 toe tot aan de sonde, of de poort in `PROBE_SNMP_TRAP_RECEIVER_PORT`.
- Controleer of de hostnaam van het apparaat, of een van zijn **Overige adressen**, het adres is waarvandaan het traps stuurt: zo worden traps aan apparaten gekoppeld.
- Controleer de pagina en de logs van de sonde op bindfouten: de poort al in gebruik, of geen rechten voor een poort onder 1024.
:::

:::details SNMPv3-traps worden geweigerd
- Open **Monitoren → Instellingen → Sondes** en kies de sonde: haar kaart **SNMP-traps** toont elke geweigerde bron met de reden en wat je moet veranderen.
- De SNMPv3-gebruiker moet horen bij een apparaat dat aan die sonde is toegewezen: zijn eigen inloggegevens, zijn inloggegevensprofiel of de standaard van zijn locatie. Een gebruiker van een apparaat dat aan een andere sonde is toegewezen, telt niet.
- Een inform heeft daarnaast de engine-ID van de sonde nodig, die op dezelfde kaart staat. Een apparaat dat een verkeerde kreeg, staat erbij als sturend naar een andere engine-ID.
- Op een globale sonde is er zo'n kaart niet: de pagina's **Overzicht** en **Logboeken** van elk apparaat vermelden de weigeringen die ervan kwamen, ook voor een apparaat dat met zijn DNS-naam is toegevoegd.
- Na een wijziging neemt de sonde de nieuwe gebruikers binnen een minuut over.
:::

:::details SNMP testen vanuit het netwerk van de sonde
Test inloggegevens, voordat je ze aan een apparaat toevoegt, met de commandoregeltools vanuit het eigen netwerk van de sonde:

:::tabs
@tab SNMP v2c
```bash
snmpget -v2c -c public 192.168.1.1 1.3.6.1.2.1.1.1.0
```
@tab SNMPv3
```bash
snmpget -v3 -u username -l authPriv -a SHA -A authpassword -x AES -X privpassword 192.168.1.1 1.3.6.1.2.1.1.1.0
```
:::

Een antwoord met de beschrijving van het apparaat betekent dat de sonde het met die inloggegevens kan walken.

Zodra het apparaat is toegevoegd, voert zijn pagina **SNMP-walk** die test voor je uit vanaf de sonde, met de inloggegevens die OneUptime ervoor bewaart, en toont alles waarop het apparaat antwoordt: zie [OID's vinden met een SNMP-walk](#oids-vinden-met-een-snmp-walk).
:::

## Volgende stappen

:::cards
- [Netwerklocaties](/docs/monitor/network-sites): Groepeer apparaten in plaatsen en vat hun gezondheid samen in de boom.
- [Netwerkverkeer](/docs/monitor/network-traffic): Zie wie met wie praat uit de flowrecords van je apparaten.
- [Netwerkgebeurtenissen](/docs/monitor/network-events): Zie wat je apparaten in hun syslog melden, en laat je erover waarschuwen.
- [Handleidingen per netwerkleverancier](/docs/monitor/network-vendor-guides): Sophos, Extreme en Cambium, van begin tot eind.
- [Pakketcapture](/docs/probe/packet-capture): Leg pakketten vast op de sonde van een apparaat voor Wireshark.
:::
