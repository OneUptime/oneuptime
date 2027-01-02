# Criteria en statussen

De criteria van een monitor bepalen wat elke controle betekent: of de monitor bereikbaar is of uitgevallen, en of OneUptime een incident meldt of een waarschuwing maakt. Statussen zijn de lijst van uw project met wat een monitor kan zijn, van **Operationeel** tot **Offline**. Deze pagina legt beide uit voor elk monitortype; de eigen pagina van elk type noemt de filters die het biedt.

:::cards
- [Hoe criteria beslissen](#hoe-criteria-beslissen): Van boven naar beneden: de eerste overeenkomst handelt, en de eerste die de status wijzigt, zet die.
- [Wat een criterium bevat](#wat-een-criterium-bevat): Filters, een overeenkomstvoorwaarde, acties en instellingen.
- [Een venster van controles beoordelen](#een-venster-van-controles-beoordelen): Mislukte controles tellen, instabiliteit opmerken, een percentiel lezen.
- [De criteria van een monitor wijzigen](#de-criteria-van-een-monitor-wijzigen): Criteria bewerken, toevoegen, herschikken en testen.
- [Monitorstatussen](#monitorstatussen): De ingebouwde statussen, en statussen van uzelf.
:::

## Hoe criteria beslissen

Telkens wanneer een monitor wordt gecontroleerd, beoordelen zijn criteria het resultaat van boven naar beneden in de lijst. Het eerste criterium waarvan de filters overeenkomen, bepaalt wat er gebeurt: het meldt zijn incidenten, maakt zijn waarschuwingen en wijzigt, als het daarvoor is ingesteld, de status van de monitor. De criteria eronder worden alleen bekeken als het geen status wijzigt, en dan alleen voor de status. Komt er geen overeen, dan gaat de monitor naar zijn **Standaard monitorstatus**. Zolang een criterium dat hem terugbrengt nog niet overeenkomt, behoudt hij in plaats daarvan zijn status: zie [Wanneer een criterium herstelt](#wanneer-een-criterium-herstelt).

```mermaid title="Hoe elke controle wordt beoordeeld"
flowchart TB
    R["Het resultaat<br/>van een controle"] --> C1{"Eerste<br/>criterium:<br/>komen de<br/>filters overeen?"}
    C1 -->|"Ja"| A["Dat criterium handelt:<br/>meldt zijn incidenten<br/>en maakt waarschuwingen"]
    C1 -->|"Nee"| C2{"Volgende<br/>criterium:<br/>komen de<br/>filters overeen?"}
    C2 -->|"Ja"| A
    C2 -->|"Geen enkele<br/>kwam overeen"| D["De monitor<br/>gaat naar<br/>zijn standaardstatus"]
    A --> Q{"Wijzigt het<br/>de status?"}
    Q -->|"Ja"| S["Het zet<br/>de status"]
    Q -->|"Nee"| N["Het eerste criterium<br/>eronder dat overeenkomt<br/>en de status wijzigt,<br/>zet die, anders gaat<br/>de monitor naar zijn<br/>standaardstatus"]
```

De volgorde hoort bij de regel. Een nieuwe monitor zet zijn criteria van slechtste naar beste: offline, dan een waarschuwing als zijn type er een heeft (een certificaat of een domein dat binnenkort verloopt), dan online. Een breed gezond criterium, zoals **Is online** op **Waar**, komt overeen met bijna elke controle, dus het staat als laatste: boven de andere zou het elke keer als eerste overeenkomen en zouden de andere nooit handelen.

Een criterium dat overeenkomt maar geen status wijzigt, zoals een criterium dat alleen een waarschuwing maakt, beslist geen status. Zijn waarschuwing gaat open en wordt opgelost zoals die van elk criterium, en de criteria eronder die de status wijzigen, worden alleen voor de status beoordeeld, op hun volgorde: de eerste daarvan die overeenkomt, zet de status en opent bij die controle niets. Komt geen van hen overeen, dan gaat de monitor naar zijn **Standaard monitorstatus**, zoals wanneer geen criterium overeenkomt. Een site die weer bereikbaar maar traag is, staat dus op **Operationeel** met zijn waarschuwing open, welke status een eerdere controle ook achterliet. Bij een nieuwe monitor is de standaard **Operationeel**; wijzig het onder **Meer velden**, onder de criteria.

Een monitor die via de API of Terraform is geschreven, kan meerdere stappen hebben, elk gecontroleerd en beoordeeld volgens eigen criteria. Hij heeft de slechtste status waartoe de laatste controle van een van zijn stappen leidt, zodat een stap die in orde is geen stap verbergt die uitgevallen is. Zodra alle stappen in orde zijn, gaat hij terug naar zijn **Standaard monitorstatus**.

> [!NOTE]
> Een criterium dat als eerste overeenkwam en geen status wijzigde, liet de monitor vroeger in de status die hij had, zolang het bleef overeenkomen: een switch die het aanbevolen waarschuwingspakket bewaakt, miste één poll, kwam terug met een poort boven 80% en bleef **Offline**, met zijn statuspagina rood, zolang de poort druk bleef. Nu beslissen alleen de criteria die de status wijzigen erover. Een monitor waarvan alle criteria de status wijzigen, wordt precies zo beoordeeld als voorheen. Dat geldt ook voor welk criterium de incidenten van een controle meldt en de waarschuwingen ervan maakt: bij een monitor die stopt bij de eerste overeenkomst, is dat nog steeds het eerste criterium dat overeenkomt.

> [!NOTE]
> Een monitor die per host, container, schijf of interface een eigen incident of waarschuwing opent, beoordeelt bij elke controle alle criteria, zodat twee hosts tegelijk met twee verschillende criteria kunnen overeenkomen. Dat is een monitor waarvan de query een **Groeperen op** heeft, zoals een metriek- of logmonitor, of een criterium dat `*` noemt voor elke schijf of interface. Dat geldt ook voor een metriekmonitor die een PromQL-expressie bewaakt: elke reeks die de expressie teruggeeft, wordt op zichzelf beoordeeld. Een monitor voor inkomende verzoeken die incidenten groepeert op een payloadveld, stopt toch bij de eerste overeenkomst.
>
> Zo'n monitor heeft toch één status, bepaald door het eerste criterium dat overeenkomt onder de criteria die de status wijzigen. Een criterium dat hem alleen terugbrengt naar zijn **Standaard monitorstatus** en geen incident of waarschuwing opent, wacht op de hosts die voldeden aan een criterium dat een andere status zet: het komt overeen zodra elk van hen eraan voldoet, wat de andere hosts ook doen. Tot dan behoudt de monitor zijn status, ook als geen criterium dat de status wijzigt overeenkomt, terwijl de incidenten en waarschuwingen van elke host nog steeds elk apart worden opgelost.
>
> Criteria die hetzelfde controleren, zijn niveaus van één controle: ze lezen dezelfde waarden, zoals dezelfde metriek, schijf, interface of tabel, en verschillen alleen in hun drempels, zoals een kritiek niveau boven 95% en een waarschuwingsniveau boven 80%. Een host in beide niveaus krijgt één incident en één waarschuwing, van het eerste niveau dat met hem overeenkomt, dus zet het ernstigste niveau bovenaan; de **Monitoringlogboeken** van de host zeggen aan welk niveau het andere hem heeft overgelaten. Criteria die verschillende dingen controleren, openen elk hun eigen incident of waarschuwing voor de host: een hete CPU en een vol geheugen zijn twee waarschuwingen, en dat geldt ook voor een drukke poort en een poort die fouten logt op een netwerkapparaat. Vroeger was dat er één: het eerste criterium dat overeenkwam, nam de host, wat het ook controleerde, zodat de tweede waarschuwing pas openging als de eerste niet meer overeenkwam.

## Wat een criterium bevat

Open een criterium: het heeft een naam en drie secties, die elk inklappen tot een samenvatting van één regel.

| Onderdeel | Wat het bevat |
| --- | --- |
| **Criterianaam** | De naam in de lijst met criteria, en in de oorzaak van elk incident en elke waarschuwing die het criterium opent. **Criteria toevoegen** noemt een nieuw criterium naar zijn filters, en de naam volgt ze tot u er zelf een typt. |
| **Filters** | Wat de controle moet laten zien, als een of meer filters. Kubernetes- en metriekmonitoren noemen ze **Waarschuwingsregels**. |
| **Acties** | Wat er gebeurt als de filters overeenkomen: de status wijzigen, een waarschuwing maken, een incident melden, of een combinatie daarvan. |
| **Instellingen** | **Schakel dit criterium in**, een optionele **Beschrijving**, wanneer het herstelt en wanneer het wordt beoordeeld en, bij monitoren voor binnenkomende verzoeken, **Incidenten en waarschuwingen groeperen op een veld uit de payload**. |

### Filters

Een filter leest één gegeven uit de controle en vergelijkt het: een **Filtertype** (wat er wordt gelezen, zoals **Reactiestatuscode**), een **Filtervoorwaarde** (hoe er wordt vergeleken, zoals **Groter dan**) en een **Waarde**. Monitoren die metrieken vergelijken, zoals Kubernetes- en metriekmonitoren, vragen in plaats daarvan om een **Voorwaarde** en een **Drempel**. Elk monitortype biedt zijn eigen filtertypen, vermeld op zijn pagina, bijvoorbeeld [Website-monitor](/docs/monitor/website-monitor#bewakingscriteria).

Vanaf twee filters verschijnt eronder de **Overeenkomstvoorwaarde**: **Alle** betekent dat elk filter moet overeenkomen, **Minstens één** dat er één genoeg is. Noemt een filter `*` voor elke schijf of interface, dan komt **Alle** overeen voor elke waarvoor alle filters overeenkomen. Met **Minstens één** telt elk filter voor datgene waar het over gaat: elke interface die uitgevallen is, krijgt een eigen incident, een apparaat dat pakketten verliest krijgt er maar één, en elk wordt apart opgelost. Een nieuw criterium begint op **Alle**.

Filters die elke controle meten, zoals **Is online**, **Reactiestatuscode** en **Reactietijd (in ms)**, bieden **Evalueer deze criteria over een bepaalde periode**. Dat beoordeelt een venster van recente controles in plaats van alleen de laatste, en begint op de laatste 5 minuten met **Alle waarden**, dat pas overeenkomt als elke controle in het venster overeenkwam. Het venster kan tot 24 uur lang zijn en de controles tellen, zoals [Een venster van controles beoordelen](#een-venster-van-controles-beoordelen) uitlegt. Zie [Evalueren over een periode](/docs/monitor/website-monitor#over-een-periode-evalueren).

Een monitor kan tot 500 criteria hebben met samen tot 1.000 filters, en de waarde van een filter kan tot 10.000 tekens lang zijn. Bij een monitor met meerdere stappen geldt dat voor elke stap. Verdeel een grotere over meerdere monitoren.

### Acties

Elke actie is een schakelaar onder **Acties**:

| Schakelaar | Wat hij doet |
| --- | --- |
| **Wanneer filters overeenkomen, wijzig de monitorstatus.** | Zet de monitor in de status die onder **Monitorstatus wijzigen naar** is gekozen. |
| **Wanneer filters overeenkomen, maak een waarschuwing aan.** | Maakt de waarschuwingen die onder **Waarschuwing maken** zijn ingesteld. Een waarschuwing informeert uw team en verschijnt nooit op een statuspagina. |
| **Wanneer filters overeenkomen, meld een incident.** | Meldt de incidenten die onder **Incident maken** zijn ingesteld. Uw statuspagina's kunnen ze tonen. |

Een incident of waarschuwing vraagt om een titel, een **Ernst** en, ingeklapt, een beschrijving, eigenaren, labels en bereikbaarheidsbeleid. Titels en beschrijvingen kunnen waarden uit de controle bevatten, zoals `{{monitorName}}`: zie [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating). Om iemand op te roepen als het criterium overeenkomt, kiest u een beleid onder **Bereikbaarheid**: zie [Bereikbaarheidsbeleid](/docs/on-call/policies).

### Instellingen

**Schakel dit criterium in** staat aan bij elk nieuw criterium. Zet het uit om een criterium te bewaren zonder het te gebruiken: het wordt bij elke controle overgeslagen, wijzigt geen status, opent niets, en zijn kop toont **Uitgeschakeld**.

**Incidenten en waarschuwingen groeperen op een veld uit de payload** opent één incident per waarde die in een inkomend verzoek wordt gevonden, zodat één webhookadres meerdere incidenten open kan houden. Zie [Incidentgroepering inschakelen](/docs/monitor/incoming-request-monitor#incidenten-groeperen-inschakelen).

**Alleen herstellen wanneer aan een eigen voorwaarde is voldaan** en **Dit criterium alleen op bepaalde dagen en tijden beoordelen** staan uit voor een nieuw criterium. Zie [Wanneer een criterium herstelt](#wanneer-een-criterium-herstelt) en [Alleen op bepaalde dagen en tijden](#alleen-op-bepaalde-dagen-en-tijden).

## Een venster van controles beoordelen

Met **Evalueer deze criteria over een bepaalde periode** aangevinkt bepaalt **Evalueren** hoe de controles van het venster worden beoordeeld, en **Voor de laatste** hoe lang het venster is, van 2 minuten tot 24 uur. De eigen voorwaarde van het filter, zoals **Is online** op **Onwaar**, zegt wat elke controle moet laten zien.

| Evalueren | Komt overeen wanneer |
| --- | --- |
| **Alle waarden** | Elke controle van het venster aan de voorwaarde voldeed. |
| **Willekeurige waarde** | Minstens één controle van het venster aan de voorwaarde voldeed. |
| **Gemiddelde**, **Som**, **Maximale waarde**, **Minimale waarde** | Dat getal over de waarden van het venster aan de voorwaarde voldoet, zoals een gemiddelde reactietijd boven 300 ms. |
| **Percentiel** | Het onder **Percentiel** gekozen percentiel, van p50 tot p99, aan de voorwaarde voldoet: p95 boven 300 ms betekent dat de traagste 5% van de controles boven 300 ms ligt. |
| **Aantal** | Het aantal controles dat aan de voorwaarde voldeed zich verhoudt zoals ingesteld onder **Overeenkomende controles**: bijvoorbeeld **Groter dan** 30. |
| **Percentage** | Hun aandeel in de controles van het venster zich verhoudt zoals ingesteld onder **Aandeel overeenkomende controles**: bijvoorbeeld **Groter dan** 10%. |
| **Statuswijzigingen** | Het aantal keren dat de controles wisselden tussen wel en niet voldoen aan de voorwaarde zich verhoudt zoals ingesteld onder **Aantal wijzigingen**. Een apparaat dat uitvalt en weer terugkomt, wisselt twee keer. |
| **Vorige controle** | Deze controle, vergeleken met de vorige controle van dezelfde sonde: bijvoorbeeld een reactietijd die meer dan 50% hoger ligt, of een site die nu plat ligt en eerder niet. Zie [Een controle met de vorige vergelijken](#een-controle-met-de-vorige-vergelijken). |

Een zin onder de instellingen van het venster leest het filter terug zoals het is ingesteld: ‘Controleer: "Is online" is onwaar bij meer dan 30 controles in de afgelopen 8 uur’.

- **Elke sonde op zich.** **Aantal**, **Percentage** en **Statuswijzigingen** tellen de controles van de sonde die de controle deed, dus een monitor die vanaf drie sondes wordt gecontroleerd, telt niet drie keer zo snel, en zijn sondes moeten het daarna eens zijn zoals bij elk criterium.
- **Een venster dat nog niet vol is.** Tot de controles terugreiken tot het begin van het venster, heeft een monitor die net is gestart minder controles dan hij zal hebben. **Aantal** en **Statuswijzigingen** komen vroeg overeen als ze **Groter dan** of **Groter dan of gelijk aan** al voorbij zijn, omdat meer controles ze alleen verhogen; al het andere wacht op een vol venster.
- **Een venster zonder controles.** Zolang het venster geen controles heeft, of nog niet vol is, beslist **Als geen gegevens**: **Ignore** wacht, **Trigger** komt overeen, en **Treat As Zero** beoordeelt het alsof de ontbrekende controles niet aan de voorwaarde voldeden.

De gemiddelden en percentielen lezen de waarden van de controles van alle sondes, zoals **Gemiddelde** altijd al deed. **Aantal**, **Percentage** en **Statuswijzigingen** worden aangeboden voor elk filter waarvoor een venster wordt aangeboden: bij Website-, API-, Ping-, IP- en Port-monitoren, voor de CPU, het geheugen, de schijven en de belasting van een server, voor **SNMP-apparaat is online** en de reactietijd van een netwerkapparaat, voor **Dagen tot verloop** van een SSL-certificaat-monitor, en bij DNS-, NTP-, database-, externe-statuspagina- en sondestatusmonitoren. **Is online** van een servermonitor wordt niet geteld: dat wordt beoordeeld op de tijd sinds de server voor het laatst rapporteerde. Metrics- en andere telemetriemonitoren beoordelen in plaats daarvan het tijdsbereik van hun query, met de eigen aggregatie van de query, die ook percentielen leest.

### Voorbeeld: een access point dat uitvalt, en een dat instabiel is

Een Ping-monitor controleert elke minuut een access point op kantoor. Voordat vensters controles konden tellen, leek een access point dat steeds wegviel op een dat uitgevallen was, of op niets. Deze drie criteria, in deze volgorde, houden de twee uit elkaar:

| Criterium | Filter | Evalueren | Zet de status op |
| --- | --- | --- | --- |
| Access point is uitgevallen | **Is online** is **Onwaar** | **Alle waarden**, **Voor de laatste** 5 minuten | **Offline**, en meldt een storingsincident |
| Access point is instabiel | **Is online** is **Onwaar** | **Statuswijzigingen**, **Groter dan** 5, **Voor de laatste** 1 uur | **Verminderd**, en meldt een instabiliteitsincident |
| Access point is online | **Is online** is **Waar** | Niet over een periode | **Operationeel** |

Zet bij het tweede **Alleen herstellen wanneer aan een eigen voorwaarde is voldaan** aan met **Statuswijzigingen**, **Kleiner dan of gelijk aan** 1, **Voor de laatste** 1 uur: het instabiliteitsincident blijft open tot het access point een uur stabiel is geweest, in plaats van te sluiten in de eerste minuut dat het bereikbaar is. Om te waarschuwen als het in 8 uur meer dan 30 pings mist, stel je het tweede criterium in plaats daarvan in op **Aantal**, **Groter dan** 30, **Voor de laatste** 8 uur.

### Een controle met de vorige vergelijken

**Vorige controle** vergelijkt elke controle met de vorige controle van dezelfde sonde, en voor de bezetting van een schijf ook van dezelfde schijf. **Voor de laatste** is hoe lang geleden die controle mag zijn, dus kies het langer dan het monitoringinterval. Het wordt aangeboden voor dezelfde filters als **Aantal**. Het wordt ook aangeboden voor **DNS-recordwaarde**, waar het het hele DNS-antwoord vergelijkt met dat van de vorige controle, met **Niet gelijk aan** of **Gelijk aan**: zie [Wanneer het DNS-antwoord verandert](/docs/monitor/dns-monitor#wanneer-het-dns-antwoord-verandert).

Een gemeten waarde, zoals een reactietijd, voldoet wanneer die meer dan de verandering onder **Verschil met de vorige controle** boven de vorige controle ligt, met **Groter dan**, of eronder, met **Kleiner dan**. De verandering is een **Waarde in de eenheid van de controle**, zoals 200 ms, of een **Procent van de vorige controle**, zoals 50%, en 0 voldoet bij elke stijging of daling. **Gelijk aan** en **Niet gelijk aan** vergelijken met de vorige waarde zelf.

Een filter dat waar of onwaar is, zoals **Is online**, en een filter op de body, een header of een expressie voldoen bij de controle die aan de voorwaarde begon te voldoen: **Is online** op **Onwaar** voldoet bij de controle waarbij de site uitviel, en pas weer bij de volgende uitval.

In beide gevallen voldoet het bij één controle, en bij de volgende houdt het criterium op te werken. Wilt u dat het de status vasthoudt die het zet, of zijn incident open laat, geef het dan een eigen herstelvoorwaarde: zie [Wanneer een criterium herstelt](#wanneer-een-criterium-herstelt).

Zonder vorige controle in het venster, zoals bij de eerste controle van de monitor, voor een net toegevoegde sonde of na een onderbreking, beslist **Als geen gegevens**: **Ignore** voldoet niet, **Trigger** voldoet, en **Treat As Zero** vergelijkt alsof de vorige controle 0 las, of niet aan de voorwaarde voldeed.

De zin onder de instellingen van het venster leest het terug: ‘Controleer: "Reactietijd (in ms)" ligt meer dan 50% boven de vorige controle’, of ‘Controleer: "Is online" is onwaar bij deze controle, maar niet bij de vorige’.

## Wanneer een criterium herstelt

Een criterium stopt met handelen zodra zijn filters niet meer overeenkomen: bij die controle worden zijn incident en waarschuwing opgelost, als **Incident automatisch oplossen** en **Waarschuwing automatisch oplossen** aan staan, en de status van de monitor volgt de criteria die dan overeenkomen.

**Alleen herstellen wanneer aan een eigen voorwaarde is voldaan** houdt het criterium van kracht nadat zijn filters niet meer overeenkomen, tot de filters onder **Herstelt wanneer** overeenkomen. Ze beginnen als het tegendeel van de filters van het criterium, over de laatste 10 minuten, en kunnen alles gebruiken wat een filter biedt, zoals een venster dat controles telt. Een criterium is van kracht zolang de monitor de status heeft die het instelt, of een incident of waarschuwing open is die het heeft gemeld. Zolang het standhoudt, telt het als een overeenkomst op zijn plaats in de lijst: een criterium erboven dat overeenkomt, neemt het nog steeds over.

Als geen criterium dat de status wijzigt overeenkomt, behoudt een monitor die een criterium van zijn **Standaard monitorstatus** heeft gehaald zijn status, zolang hij ook een criterium heeft dat hem alleen naar die status terugbrengt en niets opent. Dat is de herstelmarge: de sjablonen gaan af boven 90% en komen terug bij 81% of minder, dus bij 89% blijft de monitor waar hij is. Zijn incidenten en waarschuwingen worden nog steeds opgelost wanneer hun eigen criterium niet meer overeenkomt. Een monitor zonder zo'n criterium gaat zoals altijd naar zijn **Standaard monitorstatus**.

## Alleen op bepaalde dagen en tijden

**Dit criterium alleen op bepaalde dagen en tijden beoordelen** stelt de dagen, **Starttijd** en **Eindtijd**, en **Tijdzone** in; de tijdzone begint als die van jou. Buiten die uren wordt het criterium overgeslagen zoals een uitgeschakeld criterium: het komt nergens mee overeen, dus wat het opende wordt opgelost, en het evaluatielogboek meldt dat het buiten zijn uren viel. De uren worden gelezen op de klok van die tijdzone, dus 08:00 blijft 08:00 na de klokwissel, en uren die eerder eindigen dan ze beginnen, lopen door tot de volgende ochtend.

Actieve uren die met de API, Terraform of de MCP-server worden geschreven, liggen op de dagen die ze noemen: de `startTime` en `endTime` van elk wekelijks venster moeten in de `activeHoursTimezone` van het criterium op zijn `startDay` en `endDay` vallen, anders wordt de schrijfactie geweigerd met een `400` die het criterium en het venster noemt en een tijd op de genoemde dag geeft om te sturen. Een weggelaten dag wordt afgeleid uit de tijd. Bij het upgraden van OneUptime is elk opgeslagen venster waarvan de tijden op een andere dag vielen dan het noemde, en in geen enkele tijdzone op die dag, op hetzelfde tijdstip van de dag verplaatst naar de dag die het noemt, en dat is vermeld in de feed van de monitor. Een venster dat een tijdzone kon verklaren, is gebleven zoals het was, zodat het criterium wordt beoordeeld zoals voorheen: het criterium toont **Actieve uren te controleren** naast zijn uren, en zijn instellingen zeggen hoe het venster is opgeslagen. Kies de dagen die u bedoelt en sla daarna de monitor op.

## Wanneer incidenten en waarschuwingen openen en sluiten

Een criterium dat incidenten meldt, opent er een wanneer het overeenkomt. Zodra de monitor herstelt, sluit het incident vanzelf als het criterium dat aangeeft.

```mermaid title="Het leven van een incident dat een criterium meldt"
flowchart TB
    M["Een controle komt<br/>overeen met het criterium"] --> Q{"Is het gemelde incident<br/>nog open?"}
    Q -->|"Ja"| N["Er opent niets nieuws"]
    Q -->|"Nee"| O["Een nieuw incident<br/>gaat open"]
    O --> K["Een latere controle komt<br/>overeen met een ander<br/>criterium, of met geen"]
    N --> K
    K --> R{"Automatisch oplossen<br/>ingeschakeld?"}
    R -->|"Ja"| X["Het incident<br/>wordt opgelost"]
    R -->|"Nee"| H["Het blijft open tot<br/>iemand het oplost"]
```

- **Eén tegelijk.** Zolang een incident dat een criterium heeft gemeld nog open is, meldt hetzelfde criterium bij een nieuwe overeenkomst geen tweede. Waarschuwingen werken net zo. Een monitor die op host of payloadveld groepeert, houdt er één open per host of waarde, en een criterium van een monitor voor inkomende e-mail met **Voor elke e-mail een nieuw incident openen** opent er één per e-mail.
- **Sluiten.** Bij een latere controle waarbij een ander criterium overeenkomt, of geen, wordt een incident opgelost waarvan het criterium **Incident automatisch oplossen** aan heeft, en ook een waarschuwing met **Waarschuwing automatisch oplossen**. Beide staan onder **Meer velden** in het incident of de waarschuwing, en de criteria waarmee een nieuwe monitor begint, hebben ze aan.
- **Als eerdere gegevens niet kunnen worden gelezen.** Sommige filters hebben gegevens van vóór de controle nodig: een filter dat naar een venster van controles kijkt, of een dat vergelijkt met wat normaal is. Zolang OneUptime die gegevens niet kan lezen, wordt zo'n criterium niet beoordeeld, tenzij de andere filters ervan het beslissen: het opent niets, wat het heeft geopend blijft open, en een status die het heeft ingesteld blijft staan. De **Monitoringlogboeken** zeggen om welk filter het gaat. Duurt dat een uur, dan krijgen de eigenaren van de monitor één keer bericht. Hetzelfde geldt voor een [JavaScript-expressie](/docs/monitor/javascript-expression) die meer tijd of geheugen nodig heeft dan is toegestaan.
- **Het criterium dat handelt.** Bij een monitor die stopt bij de eerste overeenkomst, meldt het eerste criterium dat overeenkomt de incidenten van de controle en maakt het de waarschuwingen ervan, ook als het geen status wijzigt en een criterium eronder de status zet. Dat criterium opent bij de controle niets: zet de criteria die de status wijzigen boven de criteria die alleen waarschuwen, de ergste eerst, zoals die van een nieuwe monitor, dan komen de status van een controle en het incident ervan van hetzelfde criterium.
- **Meerdere sondes.** Een monitor die door meer dan één sonde wordt gecontroleerd, verandert alleen als zijn sondes het eens zijn. Zie [Hoe criteria worden geëvalueerd](/docs/monitor/create-monitor#hoe-criteria-worden-geëvalueerd).
- **Een bovenliggende monitor die uitvalt.** Op de pagina **Configuratie → Afhankelijkheden** van een monitor noemt **Afhankelijk van monitoren** de monitoren waarvan hij afhangt. Zolang een van die monitoren een status heeft die onder **Onderdrukken als status van bovenliggende monitor is** staat (elke offline-status als dat leeg blijft), opent de monitor geen incidenten of waarschuwingen. Zijn status verandert nog steeds, en wat open staat, wordt nog steeds opgelost.
- **Gepland onderhoud.** Een monitor in een lopende onderhoudsgebeurtenis wordt niet gecontroleerd, dus zijn criteria draaien niet. Zie [Gepland onderhoud – Overzicht](/docs/scheduled-maintenance/index).

Om te zien hoe een controle is beoordeeld, opent u het **Overzicht** van de monitor: de kaart **Monitorsamenvatting** toont welk criterium overeenkwam en wat elk criterium deed, inclusief een incident dat werd overgeslagen omdat er al een open stond. Bij een monitor die metrics controleert (een metrics-monitor, of een monitor voor een host, Kubernetes, Docker, Proxmox of andere infrastructuur) tekent de kaart bovenaan het overzicht die metrics in een grafiek, met de waarde van elk criterium als een lijn, zodat u ziet hoe dicht ze bij een overeenkomst zijn.

## Wie bericht krijgt als hij uitvalt

**Als dit uitvalt** zegt in een paar zinnen wat er gebeurt als de monitor uitvalt en wie bericht krijgt: de status die hij instelt, het incident of de waarschuwing die hij opent, wie een e-mail krijgt en wie hij oproept, bij naam. Alles wat zou verhinderen dat iemand bericht krijgt, staat op een eigen regel, met een link naar de pagina waar u het oplost. U vindt het in het **Overzicht** van een monitor, onder de criteria op de pagina **Criteria**, in de criteriastap van **Monitor maken** voor de monitor die u instelt, en in de begeleide installatie voor websites.

Het stelt de keten vast zoals een echt incident of een echte waarschuwing dat doet: met de eigenaarsregels, privacyregels, labelregels en bereikbaarheidsregels van uw project, de incidentregel voor waarschuwingen die van een waarschuwing een incident maakt, en wie de eerste escalatieregel van elk bereikbaarheidsbeleid nu bereikt. Een bereikbaarheidsregel die vraagt wie de eigenaar van een waarschuwing is (**Eigenaar van waarschuwing**), wordt vergeleken met de eigenaren die de waarschuwing zal hebben: de personen en teams die de criteria noemen, de eigenaren van het netwerkapparaat dat de monitor bewaakt, en wie eigenaarsregels toevoegen. Een plaatshouder in de titel die pas een controle invult, wordt getoond zoals hij is geschreven. **Keten tonen** opent hem rij voor rij:

| Rij | Wat hij zegt |
| --- | --- |
| **Status** | De status die de criteria instellen. |
| **Opent** | Het incident of de waarschuwing, de ernst tussen haakjes en de titel. |
| **E-mails** | Wie de e-mail bij het aanmaken bereikt: de eigenaren, de eigenaren die eigenaarsregels toevoegen, of de Projecteigenaren als er geen zijn. Wie de oproep van de bereikbaarheidsdienst eerst bereikt, krijgt niet ook nog de e-mail als eigenaar. |
| **Eigenaarsregels** | De eigenaarsregels die eigenaren toevoegen. |
| **Privé** | Waarom het privé is: een privacyregel of de criteria. Een privé-incident verschijnt op geen enkele statuspagina en informeert geen abonnees, en alleen de eigenaren, de Projecteigenaren en de Projectbeheerders kunnen het zien. |
| **Labelregels** | De labelregels waarvan de labels veranderen welke bereikbaarheidsregels oproepen. |
| **Bereikbaarheidsregels** | De bereikbaarheidsregels die erbij passen. Bij een regel die vergelijkt wie de eigenaar van een waarschuwing is, staat welke eigenaar hem laat overeenkomen. |
| **Bereikbaarheidsbeleid** | Elk beleid dat die regels uitvoeren: wie de eerste en latere escalatieregels nu bereiken en waarmee, of het zich herhaalt, en wie het niet bereikt, en waarom. |
| **Statuspagina's** | De statuspagina's die het tonen, elk met de monitorgroep waarlangs ze de monitor toont. |
| **Chatkanalen** | Overeenkomende meldingsregels voor Slack, Microsoft Teams, Mattermost en Matrix die berichten plaatsen bij statuswijzigingen, incidenten of meldingen. |
| **Groeperingsregel** | De groeperingsregel voor waarschuwingen of incidenten die het in een episode groepeert, en wie die episode oproept: de bereikbaarheidsregels voor episodes die erbij passen, de labelregels voor episodes waarvan de labels ze laten overeenkomen, en elk beleid waarmee ze oproept, met wie dat beleid nu bereikt. De rij zegt ook wie de eigen e-mail bij het aanmaken van de episode bereikt, welke eigenaarsregels voor episodes de eigenaren toevoegen en welke meldingsregels voor chat erover berichten plaatsen. Een regel die de episode pas opent zodra meerdere overeenkomende incidenten of waarschuwingen lopen, zegt hoeveel. Staat bij een groeperingsregel voor waarschuwingen **Meld op de episode in plaats van elke waarschuwing** aan, dan zegt de rij ook dat de waarschuwingen in de episode zelf niemand oproepen, eigenaren geen e-mail sturen en niets in de chat plaatsen. Staat bij een groeperingsregel voor incidenten **Episoden weergeven op statuspagina** aan, dan zegt de rij ook welke statuspagina's de episode tonen, of dat geen enkele dat doet omdat ze privé is. |
| **Incidentregel** | Bij een waarschuwing: de incidentregel voor waarschuwingen die er een incident van maakt, meteen of als de waarschuwing open blijft, en dat incident, beschreven zoals elk incident. |
| **Workflows** | Ingeschakelde workflows die worden geactiveerd wanneer deze monitor zijn status bijwerkt of een openbaar incident, een openbare waarschuwing of een openbare episode opent. |
| **Afhankelijkheden** | Bovenliggende monitoren waarvan deze monitor afhankelijk is, met vermelding wanneer er een momenteel waarschuwingen onderdrukt. |
| **Onderhoud** | Lopende of aankomende geplande onderhoudsvensters die deze monitor omvatten. |

### Wat verhindert dat iemand bericht krijgt

| Wat het verhindert | Link |
| --- | --- |
| Geen criteria wijzigen de status of openen een incident of waarschuwing. | **Criteria openen** |
| Niemand wordt opgeroepen: geen bereikbaarheidsregel komt overeen, of het project heeft nog geen bereikbaarheidsbeleid. | **Oproepen instellen** |
| De monitor opent waarschuwingen, en alleen incidenten hebben bereikbaarheidsregels. | **Oproepen instellen** |
| Een groeperingsregel voor waarschuwingen meldt op de episode in plaats van elke waarschuwing, en voor de episode wordt geen bereikbaarheidsbeleid uitgevoerd. | **Groeperingsregels openen** |
| Een bereikbaarheidsbeleid heeft geen escalatieregels. | **Bereikbaarheidsbeleid openen** |
| Een bereikbaarheidsbeleid bereikt nu niemand. | **Bereikbaarheidsbeleid openen** |
| Een bereikbaarheidsbeleid bereikt op dit moment niemand in een later escalatieniveau. | **Bereikbaarheidsbeleid openen** |
| Een bereikbaarheidsbeleid heeft herhalen ingeschakeld met 0 herhalingen, waardoor het na één ronde stopt. | **Bereikbaarheidsbeleid openen** |
| Iemand die een beleid oproept, is niet bereikbaar: hij heeft zich afgemeld, heeft geen geverifieerde methode, wordt alleen opgeroepen waar de laatste oproepen niet zijn afgeleverd, of heeft geen regel voor de ernst in een project zonder terugvaloptie. | **Gereedheid openen** |
| Sms, oproepen, WhatsApp of Telegram staan uit in het project. | **Meldingskanalen openen** |
| Het project heeft geen tegoed meer voor sms en oproepen (OneUptime Cloud). | **Facturering openen** |
| De server kan nog geen e-mail, sms of oproepen versturen, of pushmeldingen staan er uit. | **Admin-dashboard openen**, voor de beheerders van de server |

Een waarschuwing die een incidentregel voor waarschuwingen omzet in een incident dat iemand oproept, is geen onderbreking: dan wordt het beleid van het incident gecontroleerd. Evenmin een incident of waarschuwing waarvoor alleen de episode die de groeperingsregel opent iemand oproept: dan wordt het beleid van de episode gecontroleerd.

Eigenaren die geen e-mail krijgen, staan na de onderbrekingen, elk met de reden en de plek waar ze zijn genoemd: iemand die geen lid is van het project, een team waarin niemand lid is (**Team openen**), of een team van een ander project, genoemd in de criteria (**Criteria openen**), bij het netwerkapparaat dat de monitor bewaakt (**Netwerkapparaat openen**) of door een eigenaarsregel (**Eigenaarsregels openen**). De eigenaren van een episode staan er op dezelfde manier, genoemd in haar groeperingsregel (**Groeperingsregels openen**) of door een eigenaarsregel voor episodes. De e-mail gaat toch uit, naar de eigenaren die hij bereikt of naar de Projecteigenaren, dus het zijn geen onderbrekingen. De inrichtingsstatus noemt ze ook, als iets dat het oplossen waard is.

### Opnieuw controleren, en wat u ziet

Het antwoord is hooguit een minuut oud, en **Opnieuw controleren** stelt het opnieuw vast. Mislukt een nieuwe controle, dan houdt de kaart het laatste antwoord en zegt eronder waarom.

De kaart noemt alleen wat u mag lezen. Een bereikbaarheidsbeleid, een regel, een statuspagina of een monitorgroep die u niet kunt zien, houdt zijn plaats zonder zijn naam. Van een privé-incident, privé-waarschuwing of privé-episode die u niet zult kunnen zien, zegt de kaart alleen dat het wordt geopend, hoe ernstig het is en dat het privé is, met de privacyregel die het privé maakt. Als een eigenaar van een netwerkapparaat, host, cluster of service komt die u niet kunt zien, zegt de kaart dat ook eigenaren die u niet kunt zien een e-mail krijgen, zonder hun namen.

## Wat een incident of waarschuwing van de controle bewaart

Een incident of waarschuwing die een monitor opent, bewaart de controle die het opende, zodat u nog lang nadat de logboeken van de monitor zelf zijn verdwenen kunt zien waarom. Onder de hoofdoorzaak noemt **Evaluatiedetails** het criterium dat overeenkwam en per filter dat overeenkwam wat de controle vond. **Details tonen** voegt de rest van het bewijs toe, de filters die niet overeenkwamen en de controle zelf: het verzoek, wanneer die liep, vanaf welke sonde en wat er terugkwam. Wat een filter vond, kan zijn:

- **Het veld.** Waar een filter **Antwoordlichaam** in een JSON-inhoud overeenkwam, zoals `checks[1].status`, of de header waarin een filter **Waarde van reactieheader** overeenkwam.
- **De waarden.** Wat elke waarde die een **JavaScript-expressie** leest bevatte toen die werd geëvalueerd, zoals `responseBody.status = "down"`.
- **Een fragment.** Een kort stuk van het antwoord rond de overeenkomst, met de overeenkomst gemarkeerd: nooit de hele inhoud.

Geheimen en persoonsgegevens worden gemaskeerd voordat er iets wordt bewaard: headers zoals `Authorization`, `Cookie` en `Set-Cookie`, velden waarvan de naam `password`, `token`, `key`, `session` of `email` zegt, en tekst die eruitziet als een bearer-token, een JWT, een kaartnummer of een e-mailadres. De URL van het verzoek is die waarmee de monitor is ingesteld, dus `{{monitorSecrets.NAME}}` blijft een naam, en een geheime querywaarde wordt gemaskeerd. De **Monitoringlogboeken** van de monitor, en elke waarde die een hoofdoorzaak citeert, worden op dezelfde manier gemaskeerd. Een incident of waarschuwing die met de hand is geopend, of voordat evaluatiedetails werden bewaard, heeft er geen.

> [!TIP]
> Als de antwoorden van een website- of API-monitor op zich gevoelig zijn, zet dan **Antwoordinhoud bewaren** uit op de kaart **Antwoordinhoud** van zijn pagina **Geavanceerd → Instellingen**. Zijn monitoringlogboeken, incidenten en waarschuwingen bewaren dan welke filters overeenkwamen, de statuscode en de responstijd, en geen enkel deel van het antwoord. Een monitor voor inkomende verzoeken heeft dezelfde schakelaar voor de verzoeken die hij ontvangt: **Verzoekinhoud bewaren**, op de kaart **Verzoekinhoud**. De schakelaar geldt voor de controles die worden uitgevoerd, en de incidenten en waarschuwingen die worden geopend, nadat u hem wijzigt. Het laatste verzoek in het overzicht van een monitor voor inkomende verzoeken volgt de schakelaar meteen. De eigen database van OneUptime bevat de laatste controle van elke sonde en het laatste verzoek nog steeds volledig tot er een nieuwe binnenkomt, omdat ze opnieuw worden beoordeeld; wat de schakelaar weglaat, krijgt niemand te zien.

## Hoe lang elke controle duurt

De evaluatiesamenvatting van elke controle, onder **Samenvatting bekijken** in de **Monitoringlogboeken** van de monitor en voor de laatste controle op zijn **Overzicht**, zegt wanneer de controle is geëvalueerd, hoe lang de evaluatie duurde en, bij een monitor die elke host, container of groep afzonderlijk beoordeelt, hoeveel reeksen er zijn beoordeeld. De tijd loopt vanaf het moment dat OneUptime de gegevens van de controle begon te lezen tot het het logboek van de controle schreef: het lezen van de gegevens, het beoordelen van de criteria en het openen van incidenten en waarschuwingen.

In **Monitoringlogboeken** toont de kolom **Duur van de controle** hoe lang elke controle duurde en markeert ze trage controles. Een streepje betekent dat de duur niet is vastgelegd.

Als een evaluatie te lang duurt voor haar monitor, waarschuwt de samenvatting u. Te lang is meer dan een tiende van de tijd tussen de controles van de monitor, nooit minder dan 5 seconden en nooit meer dan een minuut:

| Monitor gecontroleerd | Waarschuwt na |
| --- | --- |
| Elke minuut | 6 seconden |
| Elke 5 minuten | 30 seconden |
| Elke 10 minuten of minder vaak | 1 minuut |
| Zodra de resultaten binnenkomen, zoals bij inkomende verzoeken en e-mails | 5 seconden |

Een tiende laat een monitor ruimte om tienvoudig te groeien voordat zijn controles elkaar in de weg zitten en achterlopen, zodat u het vroeg merkt. Onder 5 seconden is een controle in orde, hoe groot ook: 16.000 reeksen beoordelen duurt ongeveer 2,5 seconden. Boven een minuut bezet ze zo lang een worker en de databases die ze leest, wat haar interval ook is. Om haar sneller te maken, maakt u de filters van haar query's nauwer, groepeert u op minder attributen of controleert u minder vaak.

## Wanneer sondes controleren

Een sonde controleert niet al haar monitoren op hetzelfde moment. Elke monitor heeft zijn eigen minuut in zijn interval, berekend uit de ID van de monitor: een die elke 5 minuten wordt gecontroleerd, kan om :01, :06 en :11 aan de beurt zijn, een andere om :03, :08 en :13. Zo heeft een sonde in elke minuut ongeveer evenveel monitoren te controleren, in plaats van vier keer per uur tegelijk alle monitoren die elke 15 minuten worden gecontroleerd. De minuut blijft hetzelfde als OneUptime opnieuw opstart en na een upgrade, en alle sondes van een monitor controleren hem in dezelfde minuut, zodat ze het eens kunnen worden over zijn status.

Elke monitor behoudt zijn interval: zijn controles liggen precies even ver uit elkaar als eerder. Wat verschuift, is wanneer in zijn interval ze draaien, en dat met minder dan een uur: een monitor die elke dag wordt gecontroleerd, wordt in het eerste uur na middernacht UTC gecontroleerd. Een monitor die elke minuut wordt gecontroleerd, heeft geen andere minuut om naar te verschuiven, en voor hem verandert er niets. Het **Overzicht** van de monitor toont wanneer zijn volgende controle gepland is.

Wilt u een monitor op exacte tijden laten controleren, stel zijn interval dan via de [API](/docs/api-reference/api-reference) of [Terraform](/docs/terraform/quick-start) in op een cron-expressie die ze noemt, in UTC. OneUptime houdt zich eraan precies zoals ze is geschreven:

| Cron-expressie | Wanneer de monitor wordt gecontroleerd |
| --- | --- |
| `0,15,30,45 * * * *` | Elk uur om :00, :15, :30 en :45 |
| `0 0-23 * * *` | Elk uur, op het hele uur |
| `0 0 * * 0-6` | Elke dag om 00:00 |
| `0 9 * * 1-5` | Maandag tot en met vrijdag om 09:00 |

Een expressie die alleen zegt hoe vaak, wordt gespreid, want dat is wat de intervallijst in het dashboard instelt: `*/15 * * * *`, `0 * * * *`, `0 */6 * * *` of `0 0 * * *`.

Direct na de upgrade naar een versie van OneUptime die deze controles spreidt, wordt elke monitor nog één keer gecontroleerd op het tijdstip dat het oude schema voor hem had, en daarna in zijn eigen minuut.

## Wanneer telemetriemonitoren controleren

Monitoren die telemetrie lezen, zoals logs-, metrics-, traces-, Kubernetes-, host- en Docker-monitoren, worden niet allemaal op hetzelfde moment gecontroleerd. Elke monitor heeft zijn eigen moment in zijn interval, berekend uit de ID van de monitor: een monitor die elke minuut wordt gecontroleerd, draait op dezelfde seconde van elke minuut, een die elke 5 minuten wordt gecontroleerd op hetzelfde moment van elke 5 minuten, en een die elk uur of minder vaak wordt gecontroleerd binnen de eerste 5 minuten van het uur of de dag die zijn interval noemt. Het moment blijft hetzelfde als OneUptime opnieuw opstart en op elke server, zodat de telemetrieopslag in de loop van de minuut beetje bij beetje wordt gelezen in plaats van door alle monitoren tegelijk.

Elke monitor behoudt zijn interval: zijn controles liggen precies even ver uit elkaar als eerder. Elke controle beoordeelt het venster dat op haar moment eindigt, ook wanneer ze later draait, bijvoorbeeld terwijl OneUptime het druk heeft, of wanneer een mislukte controle een paar seconden later opnieuw wordt geprobeerd. Zo dekt een venster dat even lang is als het interval precies de tijd sinds de vorige controle: er worden geen gegevens twee keer beoordeeld, en er worden er geen overgeslagen. Een venster omvat zijn begin maar niet zijn einde, dus gegevens met een tijdstempel precies op het moment waarop het ene venster eindigt en het volgende begint, worden één keer beoordeeld, door de latere controle. De evaluatiesamenvatting van een controle, onder **Samenvatting bekijken** in de **Monitoringlogboeken** van de monitor, zegt welk venster ze heeft beoordeeld, en dat doet ook de hoofdoorzaak van een incident of een waarschuwing die ze opent. Zolang OneUptime meer dan een minuut achterloopt met het lezen van de telemetrie die het heeft ontvangen, eindigt het venster van een controle in plaats daarvan op het punt waar OneUptime met lezen is gebleven, zodat een controle nooit gegevens beoordeelt die nog wachten tot ze gelezen worden. Als OneUptime zo ver achterraakt dat de volgende controle van een monitor gepland is voordat de vorige is begonnen, draait alleen de vorige, voor haar eigen venster, en wordt het venster daarna niet gecontroleerd.

Agents en collectors sturen telemetrie in pakketten, dus de laatste seconden van een venster komen pas na het einde ervan binnen. Een controle wacht erop als de volgende ze niet opnieuw leest, zoals bij een venster van 1 minuut dat elke minuut wordt gecontroleerd: ze beoordeelt haar venster 20 seconden na het einde, of tot een minuut erna zolang OneUptime nog opslaat wat het heeft ontvangen. Bij een langer venster, zoals een van 5 minuten dat elke minuut wordt gecontroleerd, beoordeelt een controle meteen, en telt de volgende mee wat te laat binnenkomt. Telemetrie telt volgens de tijd die ze draagt, niet volgens het moment waarop ze binnenkomt: komt die van u meer dan 20 seconden te laat binnen, kies dan een langer venster. Beveiligingsgebeurtenissen tellen vanaf het moment dat ze binnenkomen, en dat geldt ook voor een crash, ANR of vastloper van een mobiele app, die vaak pas wordt verstuurd wanneer de app de volgende keer wordt geopend. Wat meer dan een dag nadat het gebeurde binnenkomt, wordt niet geteld.

Wat verschuift, is wanneer in zijn interval een controle draait: tot één interval later, en nooit meer dan 5 minuten later. Een incident of een waarschuwing kan tot zoveel later openen dan wanneer elke controle aan het begin van haar interval zou draaien, en soms eerder. Het **Overzicht** van de monitor toont wanneer zijn volgende controle gepland is.

Een nieuwe monitor wordt binnen enkele seconden na het aanmaken gecontroleerd, voor het venster dat dan eindigt, en daarna op zijn eigen moment. Dat geldt ook voor een monitor die controles heeft gemist terwijl hij uit stond of terwijl OneUptime gestopt was. Wanneer u het interval van een monitor wijzigt, gaat zijn volgende controle naar het nieuwe interval. Direct na de upgrade naar een versie van OneUptime die controles spreidt, wordt elke monitor nog één keer gecontroleerd op het tijdstip dat het oude schema voor hem had, en daarna op zijn eigen moment.

## De criteria van een monitor wijzigen

:::steps
### De criteriapagina openen

Ga naar **Monitoren** en open de monitor. Klap **Configuratie** uit in het zijmenu en klik op **Criteria**. De kaart **Criteria** toont elk criterium, wat het controleert en wat het doet.

### Op Bewakingscriteria bewerken klikken

De editor toont elk criterium uitgeklapt. Klik op de kop van een criterium om het tot één regel in te klappen: de naam, hoeveel filters het heeft en wat het doet.

### Criteria toevoegen, wijzigen of herschikken

**Criteria toevoegen** voegt er onderaan een toe, uitgeklapt en vernoemd naar zijn filter. Sleep een criterium aan de greep links om het te verplaatsen: de eerste overeenkomst wint, dus zet het slechtste geval bovenaan. **Criteria verwijderen** haalt er een weg; een monitor houdt minstens één criterium.

### De criteria opslaan

Klik op **Wijzigingen opslaan**. De volgende controle wordt met de nieuwe criteria beoordeeld. Een open incident of open waarschuwing waarvan u de criteria hebt verwijderd, wordt bij het opslaan opgelost als die was ingesteld om zichzelf op te lossen, want daarna kan niets hem meer oplossen: de tijdlijn ervan zegt waarom.

### De monitor testen

Bij een monitor die sondes controleren, klikt u op de kaart op **Monitor testen**: de test begint op een sonde die de monitor controleert. Kies desgewenst een andere onder **Selecteer sonde** en klik dan op **Test uitvoeren**. **Testresultaat van monitor** toont wat de controle vond. Het zegt ook aan welk criterium het antwoord voldoet en wat er zou volgen: de status, het incident of de waarschuwing, en wie bericht krijgt.
:::

Een handmatige monitor heeft geen criteria: u stelt zijn status zelf in. Zie [Status bijwerken](/docs/monitor/manual-monitor#de-status-bijwerken).

## Monitorstatussen

Een monitor staat altijd in een van de statussen van uw project. Een nieuw project heeft er drie, van gezondst tot slechtst:

| Status | Plaats | Kleur | Wat OneUptime ermee doet |
| --- | --- | --- | --- |
| **Operationeel** | 1 | Groen | Nieuwe monitoren beginnen erin, en het is de **Standaard monitorstatus** van een nieuwe monitor. Ingebouwd. |
| **Verminderd** | 2 | Geel | Niets uit zichzelf: een criterium van u zet een monitor hierin. |
| **Offline** | 3 | Rood | Het offline-criterium van een nieuwe monitor zet hem hierin, en OneUptime behandelt een monitor met deze status als uitgevallen. Ingebouwd. |

De lijst is een volgorde. Waar monitoren samen worden getoond, wint de status die het laagst in de lijst staat: een monitorgroep, een statuspaginagroep en de algemene status van een statuspagina tonen elk de slechtste status van hun monitoren.

### Waar een status telt

| Waar | Wat de status bepaalt |
| --- | --- |
| De lijst **Monitoren** | De huidige status van elke monitor. **Niet operationeel** toont de monitoren in elke status behalve de operationele, met een rood getal ernaast. Monitoren waarvan de bewaking uit staat, ontbreken daar: niets controleert ze, en **Uitgeschakeld** toont ze. **Uitgeschakeld** staat in het zijmenu onder **Alle monitoren**, met een grijs getal: de bewaking uitzetten is een keuze, geen storing. Naast **Niet operationeel**, onder **Aandacht vereist**, toont **Sondes losgekoppeld** de monitoren waarvan de ingeschakelde sondes allemaal losgekoppeld zijn, en **Geen sonde ingeschakeld** de monitoren die geen ingeschakelde sonde controleert: hun sondes zijn allemaal uitgeschakeld, of ze hebben er geen. |
| Statuspagina's | De kleur van elke rij, en haar beschikbaarheid: alleen de statussen in **Telt als downtime** van de pagina tellen mee. Een nieuwe statuspagina begint met elke status behalve de operationele. Zie [Kiezen wat de pagina toont](/docs/status-pages/index#kiezen-wat-er-op-de-pagina-komt). |
| Monitorgroepen | De status van de groep: de slechtste van haar monitoren. Zie [Monitorgroepen](/docs/monitor/monitor-groups). |
| Netwerklocaties | De gezondheid van de locatie waar de monitor aan hangt: zijn status telt daar mee naast de netwerkapparaten. Zie [Monitoren op een locatie](/docs/monitor/network-sites#monitoren-op-een-locatie). |
| SLO's | De downtime die een SLO telt, op basis van zijn eigen lijst met statussen. Zie [Welke statussen als downtime tellen](/docs/slo/introduction#welke-statussen-als-downtime-tellen). |
| Afhankelijkheden | Of een bovenliggende monitor de incidenten en waarschuwingen van de monitoren die van hem afhangen tegenhoudt: standaard zolang hij een offline-status heeft. |

Een status die u later toevoegt, wordt niet toegevoegd aan de lijst **Telt als downtime** van een bestaande statuspagina: voeg hem daar zelf toe.

### Een eigen status toevoegen

:::steps
### Monitorstatus openen

Ga naar **Monitoren → Instellingen → Monitorstatus**. **Instellingen** is ingeklapt in het zijmenu: klap het eerst uit. De kaart **Monitorstatussen** toont de statussen van gezondst tot slechtst.

### De status maken

Klik op **Monitorstatus aanmaken** en vul **Naam**, **Beschrijving** en **Kleur** in. De nieuwe status komt direct boven de offline-status, zodat een storing nog steeds als het slechtste telt.

### Hem op zijn plaats zetten

Sleep de status aan zijn greep. Een status lager in de lijst telt als slechter dan elke status erboven.

### Hem in een criterium gebruiken

Een status doet niets totdat een criterium monitoren erin zet. Kies hem onder **Monitorstatus wijzigen naar** bij het criterium dat hem moet instellen.
:::

De operationele en de offline-status zijn gemarkeerd als **Ingebouwd**: u kunt ze hernoemen en hun kleur wijzigen, maar niet verwijderen. Via de API en Terraform kunt u meer statussen als operationeel of offline markeren, en een project houdt er altijd minstens één van elk. In OneUptime Cloud vereist het maken of wijzigen van een status het Growth-abonnement. Statussen beheren vereist de rol Projecteigenaar, Projectbeheerder of Monitorbeheerder, of een aangepaste rol met de bijbehorende machtiging voor monitorstatussen.

### De statustijdlijn

Elke statuswijziging blijft bewaard in de **Statustijdlijn** van de monitor: wanneer ze begon, hoe lang ze duurde, en **Oorzaak bekijken** voor het criterium dat haar instelde. **Monitorstatusgebeurtenis aanmaken** voegt handmatig een status toe. Een status die bij het toevoegen al voorbij was, hoort alleen bij de geschiedenis: de eigenaren van de monitor krijgen niet te horen dat hij die status heeft. Bij een monitor die sondes controleren, zet de volgende controle die overeenkomt met een criterium met een status die status opnieuw.

Een statuswijziging brengt de eigenaren van de monitor alleen op de hoogte als zij **Monitorstatus gewijzigd** in hun meldingsinstellingen hebben ingeschakeld: het staat in het begin uit. Zie [Wat aan staat voor een nieuw lid](/docs/notifications/notification-settings#wat-er-aanstaat-voor-een-nieuw-lid).

## Een monitorstatus archiveren

Archiveer een status die uw team niet meer moet gebruiken, in plaats van die te verwijderen. Archiveren wijzigt geen enkele monitor: een monitor in die status blijft erin tot zijn status verandert, en de statustijdlijn toont hem nog.

- **Archiveren** staat in het menu **⋯** van de rij. Het vraagt eerst om bevestiging en toont de monitorcriteria, sjablonen en statuspagina's die zijn ingesteld om de status te gebruiken: die blijven hem gebruiken tot u ze wijzigt.
- **Niemand kan hem nog kiezen.** Een criterium, het statusmenu van een monitor, de monitorstatus van een incident of onderhoudsgebeurtenis en de downtimestatussen van een statuspagina laten hem weg. De API, Terraform en MCP weigeren hem.
- **Gearchiveerde statussen staan apart**, in de ingeklapte sectie **Gearchiveerde monitorstatussen** onder de tabel. **Uit het archief halen** zet er een terug zoals hij was.
- **De ingebouwde statussen kunnen niet worden gearchiveerd.** Nieuwe monitoren beginnen in de operationele status, en OneUptime beschouwt een monitor in de offline status als uitgevallen. Hun **Archiveren** is vergrendeld, met de reden.

## Problemen oplossen

:::details De site is uitgevallen, maar de monitor blijft Operationeel
Een criterium hoger in de lijst kwam eerst overeen. Open **Configuratie → Criteria** en controleer de volgorde: het gezonde criterium staat als laatste. Controleer ook dat bij het offline-criterium **Schakel dit criterium in** aan staat, en dat zijn actie **Wanneer filters overeenkomen, wijzig de monitorstatus.** aan staat met een gekozen status.
:::

:::details Er werd geen incident geopend toen de monitor uitviel
Controleer het criterium dat overeenkwam: **Wanneer filters overeenkomen, meld een incident.** moet aan staan. Er wordt geen incident gemeld zolang het incident van hetzelfde criterium nog open is, zolang een bovenliggende monitor uit **Afhankelijk van monitoren** is uitgevallen, of zolang de monitor in gepland onderhoud is. De kaart **Monitorsamenvatting** in het **Overzicht** van de monitor vertelt welke het was.

Een criterium erboven dat geen status wijzigt, zoals een waarschuwing bij trage antwoorden, kan als eerste overeenkomen: het maakt zijn waarschuwing, het criterium eronder zet de status en meldt zijn incident alleen bij een controle waarbij het de eerste overeenkomst is. Sleep de criteria die de status wijzigen boven de criteria die alleen waarschuwen.
:::

:::details De monitor ging terug naar zijn standaardstatus terwijl een waarschuwing open bleef
Het criterium van de waarschuwing wijzigt geen status, dus het houdt de monitor niet vast in de status die een eerdere controle zette. Het eerste criterium dat overeenkomt en de status wijzigt, zet die, en als geen enkel dat doet, gaat de monitor naar zijn **Standaard monitorstatus**. Geef het criterium dat een status zet een eigen herstelvoorwaarde om die status vast te houden zolang een probleem duurt: zie [Wanneer een criterium herstelt](#wanneer-een-criterium-herstelt).
:::

:::details Het incident blijft open nadat de monitor herstelde
Open het criterium van het incident en klap **Meer velden** in zijn incident uit: **Incident automatisch oplossen** moet aan staan. Het criterium van een incident verwijderen, of een sjabloon synchroniseren dat het niet meer heeft, lost het incident op als het was ingesteld om zichzelf op te lossen, en dat doet ook het incident uit een criterium halen dat u houdt, via de API, Terraform of de synchronisatie van een sjabloon. Een incident dat open is gebleven door zo'n wijziging in een eerdere versie van OneUptime, of dat handmatig moet worden opgelost, lost u zelf op.
:::

:::details De verwijderknop van Offline is vergrendeld
**Operationeel** en **Offline** zijn ingebouwd: OneUptime zet monitoren erin, dus ze kunnen worden hernoemd maar niet verwijderd. Verwijder in plaats daarvan een eigen status, of hernoem de ingebouwde.
:::

## Volgende stappen

:::cards
- [Een monitor maken](/docs/monitor/create-monitor): De drie stappen van een nieuwe monitor.
- [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating): Waarden uit de controle in titels en beschrijvingen zetten.
- [Monitorgroepen](/docs/monitor/monitor-groups): Meerdere monitoren tot één status samenvoegen.
- [Incidenten – Overzicht](/docs/incidents/index): Wat er gebeurt nadat een criterium een incident meldt.
:::
