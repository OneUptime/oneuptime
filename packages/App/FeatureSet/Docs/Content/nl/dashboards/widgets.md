# Dashboard-widgets

Een widget is één tegel op een dashboard. Deze pagina beschrijft elke widget uit de catalogus **Widget toevoegen**, wat hij toont en de instellingen die ertoe doen, in de groepen van de catalogus zelf. Om widgets op het raster te plaatsen en op te slaan, zie [Een dashboard maken](/docs/dashboards/authoring).

:::cards
- [Welke widget moet ik gebruiken?](#welke-widget-moet-ik-gebruiken): Kies op basis van de vraag die de tegel beantwoordt.
- [Grafieken en getallen](#grafieken-en-getallen): Grafiek, Waarde, Meter en Tabel, vanuit een metrics-query.
- [Logs, traces en beveiliging](#logs-traces-en-beveiliging): Volumegrafieken, live stromen en lijsten.
- [Lijsten en tabellen sorteren](#lijsten-en-tabellen-sorteren): Sorteer op een kolom, en stel de volgorde in die iedereen ziet.
- [Als een widget niet kan worden weergegeven](#als-een-widget-niet-kan-worden-weergegeven): Wat een kapotte widget toont, en hoe je hem herstelt.
:::

## Welke widget moet ik gebruiken?

Begin bij de vraag die de tegel moet beantwoorden:

| De vraag | De widget |
| --- | --- |
| Hoe is een metric in de loop van de tijd veranderd? | **Grafiek** |
| Hoeveel logs, van welke ernst, in de loop van de tijd? | **Logboekgrafiek** |
| Hoe snel zijn verzoeken, en hoeveel mislukken er, in de loop van de tijd? | **Tracegrafiek** |
| Wat is één getal op dit moment? | **Waarde**, of **Meter** als het een bekend bereik heeft |
| Welke hosts, services of endpoints springen eruit? | **Tabel** of **Tracetabel** |
| Wat gebeurt er op dit moment? | **Logstroom**, **Tracelijst**, **Incidentenlijst** of **Waarschuwingslijst** |
| Zijn al onze sites in de lucht? | **Monitorlijst** |
| Halen we de betrouwbaarheid die we hebben beloofd? | **SLO** of **SLO-lijst** |
| Komen mensen door een flow heen, en komen ze terug? | **Trechter** of **Gebruikersretentie** |
| In welke toestand zijn onze clusters en hosts? | Een widget uit de groep Infrastructuur |
| Waar ter wereld ligt ons netwerk, en wat ligt er plat? | **Netwerkkaart** |
| Wat kosten onze clouds, en welk team geeft het uit? | **Cloudkosten** |
| Een kop, een notitie, de tijd op een ander kantoor? | **Tekst** of **Klok** |
| Gegevens die buiten OneUptime staan? | Een widget uit de groep Externe gegevensbronnen |
| Iets wat geen enkele widget dekt? | **HTML**, zodra je zeker weet dat geen andere widget het doet |

```mermaid title="Een widget kiezen, één vraag tegelijk"
flowchart TB
    q1("Verandert het antwoord<br/>in de loop van de tijd?") -->|"Ja"| w1["Grafiek, Log Chart<br/>of Trace Chart"]
    q1 -->|"Nee"| q2("Is het één getal?")
    q2 -->|"Nee"| q3("Zijn het dingen<br/>en hun toestand?")
    q2 -->|"Ja"| w2["Waarde, of een Meter<br/>bij een bekend bereik"]
    q3 -->|"Ja"| w3["Een lijstwidget,<br/>of een tabel"]
    q3 -->|"Nee"| w4["Tekst, Klok<br/>of HTML"]
```

De meeste dashboards combineren er een paar: een grafiek bovenaan, een of twee waarden ernaast, een tekstkop, en een of twee lijsten eronder.

## Grafieken en getallen

Deze vier widgets lezen een metrics-query, opgebouwd zoals de metrics-verkenner er een opbouwt: kies een metric en een aggregatie, voeg attribuutfilters toe, en groepeer op een attribuut om één reeks per waarde te krijgen.

### Grafiek

Een tijdreeks van een of meer metrics-query's over het tijdsbereik van het dashboard. **Grafiektype** tekent haar als lijn-, staaf-, vlak-, gestapelde vlak- of cirkeldiagram. **Query toevoegen** voegt nog een metrics-query toe, en **Formule toevoegen** een formule om ze te combineren met `+`, `-`, `*`, `/`, `%`, `^` en haakjes, zoals in `(1 - a) * 100`. De **Weergave-instellingen** van elke query voegen een legenda en een eenheid toe, een kleur, waarschuwings- en kritieke lijnen, en een snelheid per seconde voor tellers die alleen maar groeien.

Elke query tekent een eigen grafiek, onder elkaar in de widget. Om een query in plaats daarvan in de grafiek van de query ervoor te tekenen, als extra lijnen op dezelfde assen, zet je **Over de vorige query leggen** aan in de **Weergave-instellingen** ervan: bijvoorbeeld `mem_used` en `mem_total` in één grafiek. Elke query na de eerste heeft deze schakelaar, en elke query waarbij hij aan staat, komt in dezelfde grafiek, zodat drie of meer query's er één kunnen delen. Zet hem uit om de query weer een eigen grafiek te geven.

Een over elkaar gelegde grafiek neemt zijn titel, zijn grafiektype en zijn linker waardeas over van zijn eerste query, dus een query erin wordt waar dat kan gelezen in de eenheid van die query. Een query in een andere eenheid van dezelfde soort wordt getekend in de eenheid van de grafiek, zoals megabytes in een grafiek in gigabytes, of seconden in een grafiek in milliseconden. Een query in een eenheid van een andere soort, zoals bytes in een grafiek in procenten, wordt tegen een tweede waardeas aan de rechterkant van de grafiek getekend, in zijn eigen eenheid, en de schakelaar zegt dat. De legenda onder de grafiek noemt de eenheid van elke as en de as waartegen elke reeks wordt getekend. Alleen een derde soort eenheid past op geen van beide assen: die wordt op een eigen schaal getekend, zonder as, en de grafiek en de schakelaar zeggen dat allebei. Lees de waarden af in de legenda en de tooltip, of geef zo'n query een eigen grafiek om hem tegen een as af te lezen.

Gebruik hem als de vorm van de lijn het verhaal vertelt: latentie, fouten, doorvoer of de lengte van een wachtrij.

### Waarde

Eén groot getal met een sparkline: de waarde van de query over het hele tijdsbereik, opgeteld voor een som of een telling, de hoogste voor een maximum, de laagste voor een minimum, en anders het gemiddelde. Een pijl vergelijkt de tweede helft van het bereik met de eerste, elke helft op dezelfde manier berekend, gekleurd volgens **Trendrichting**: of een hogere waarde beter of slechter is, of afgeleid uit de naam van de metric. Wijs de pijl aan om de waarde van beide helften te zien, en de sparkline om de waarde en het tijdstip van elk punt af te lezen. **Waarschuwingsdrempel** maakt de achtergrond geel en **Kritieke drempel** rood zodra de waarde ze bereikt. In de **Weergave-instellingen** van de query maakt **Omzetten naar snelheid per seconde** er een snelheid van, zoals verzoeken per seconde bij een telling van verzoeken, en **Eenheid** bepaalt in welke eenheid die wordt getoond.

Gebruik hem als één getal de vraag beantwoordt: het foutpercentage, de P95-latentie, of het aantal verzoeken dat vandaag is afgehandeld.

### Meter

Een wijzerplaat tussen een minimum en een maximum, 0 en 100 tenzij je ze instelt, met een gele zone vanaf **Waarschuwingsdrempel** en een rode zone vanaf **Kritieke drempel**.

Gebruik hem als de waarde binnen een bekend bereik valt: CPU- of schijfgebruik in procenten, of de capaciteit van een wachtrij.

### Tabel

Metric-waarden als rijen. **Groeperen op attributen** geeft één rij per waarde, zoals één per `host.name`; zonder groepering is elke rij een tijdsblok. **Metrieken en kolommen** bepaalt de kolommen: metrics, en formules daarover, zoals beschikbaarheid in procenten. Als je groepeert, maakt **Samenvatten over de tijd** van de reeks van elke rij één waarde: de laatste waarde, het gemiddelde, de som, het minimum of het maximum.

Zet **Kleuren op drempels** aan in een kolom om de waarden te kleuren: een waarde die de **Waarschuwingsdrempel** bereikt, wordt amber, met een driehoek, en een waarde die de **Kritieke drempel** bereikt, wordt rood en vet, met een cirkel. Een procentkolom begint bij 80 en 90. Kies voor een kolom waarin lage waarden het probleem zijn, zoals vrije schijfruimte, **Lager is slechter** onder **Richting**.

Drempels lezen het getal dat de tabel toont, dus een gebruiksmetric die als fractie van 1 wordt verstuurd, zoals `system.cpu.utilization`, wordt als percentage getoond en vergeleken. Onder **Drempelkleuren** vult **Gekleurde achtergrond** de hele cel in plaats van het getal te kleuren.

Gebruik hem voor een uitsplitsing in plaats van een trend: de luidruchtigste hosts, de fouten per service, de verzoeken per endpoint.

### Waardetoewijzingen

Een getal kan zeggen wat het betekent. Geef onder **Waardetoewijzingen**, in de instellingen van een waarde of van de kolom van een tabel, aan hoe sommige waarden worden getoond: `DOWN` in rood bij 101, groen van 0 tot 80, of `UNKNOWN` in grijs als er niets binnenkomt. Elke toewijzing geldt voor een van deze drie:

- **Waarde**: één getal of één tekst, zoals 101 of `failed`.
- **Bereik**: elk getal van het ene tot en met het andere. Laat een kant leeg als er aan die kant geen grens is.
- **Geen gegevens**: er is helemaal geen waarde.

Geef er een tekst, een kleur of allebei aan. Met alleen een kleur blijft het getal staan, in die kleur. Een tekst komt in de plaats van het getal, tenzij je **Waarde naast de tekst tonen** aanzet. Net als drempels lezen toewijzingen het getal dat de widget toont, en de kleur van een toewijzing gaat voor die van een drempel.

Passen er twee bij dezelfde waarde, dan geldt de eerste in de lijst; sleep ze in de gewenste volgorde. Bij bereiken van 0 tot 80 en van 80 tot 95 valt een meting van 80 in het eerste.

### Een monitor volgen

Een getal kan er goed uitzien terwijl wat het meet eruit ligt. Kies een monitor onder **Monitorstatus**, in de instellingen van een waarde of een grafiek, en de widget zegt het zolang die monitor niet operationeel is. Een waarde toont de status van de monitor, zoals “Offline”, in de kleur van de status, met het getal ernaast. Een grafiek toont de status naast de titel en houdt zijn lijnen. Zodra de monitor is hersteld, gaat de widget bij de volgende verversing vanzelf terug.

Wie de monitor niet mag zien, ziet de widget zonder de status.

## Tekst, klok en HTML

Deze widgets hebben geen gegevensbron nodig.

### Tekst

Een regel of een blok tekst, voor een kop, een notitie of links naar je runbooks. Zet **Markdown** aan om koppen, links, lijsten, code en tabellen te tekenen; anders wordt de tekst getoond zoals je hem typt, desgewenst vet, cursief of onderstreept.

### Klok

De huidige tijd in elke tijdzone, als cijfers of als analoge wijzerplaat, met een label zoals "Kantoor Sydney". Zonder tijdzone toont hij die van elke kijker zelf. Voeg er een per kantoor toe om te zien wie er wakker is.

### HTML

Je eigen HTML, CSS en JavaScript, getekend als een widget. De instellingen zijn de HTML-body, een optioneel stylesheet, een optioneel script en drie schakelaars voor machtigingen.

Gebruik hem als je iets nodig hebt wat geen ingebouwde widget dekt: een ingesloten badge van een derde partij, een tabel uit een interne API, een eigen legenda, of een set opgemaakte links naar je eigen tools.

#### Wat hij wel en niet kan

De widget wordt weergegeven in een afgeschermd frame (sandbox) op een eigen, geïsoleerde origin. Binnen dat frame kan je code zo ongeveer alles: DOM opbouwen, timers draaien, gegevens ophalen van elke URL, tekenen op een canvas.

Wat hij niet kan, is de OneUptime-pagina eromheen bereiken. Hij heeft geen toegang tot de DOM van het dashboard, de cookies, de lokale opslag of de API-sessie, en hij kan het browsertabblad niet ergens anders heen laten navigeren. Dat geldt of het dashboard nu privé is of openbaar gedeeld.

Twee gevolgen die je moet kennen voordat je iets plakt:

- Een `fetch` vanuit de widget is een cross-origin-verzoek vanaf een ondoorzichtige origin, dus de server die je aanroept moet het toestaan met CORS. De OneUptime-API aanroepen vanaf hier wordt niet ondersteund.
- De widget begint transparant. Stel in je CSS een achtergrond in op `body` als je wilt dat hij de kaart vult. In het donkere thema begint zijn tekst licht en heeft zijn element `<html>` de klasse `dark`: begin een CSS-regel met `html.dark` om alleen het donkere thema op te maken.

#### Dashboardvariabelen gebruiken

Schrijf `{{variableName}}` ergens in de HTML, de CSS of het JavaScript en het wordt vervangen door de huidige waarde van die variabele voordat de widget wordt weergegeven. Een nieuwe waarde kiezen geeft de widget opnieuw weer. Een plaatsaanduiding die een variabele noemt die niet bestaat, blijft staan zoals ze is.

Scripts krijgen dezelfde waarden, plus het tijdsbereik van het dashboard, in `window.ONEUPTIME`:

```javascript title="window.ONEUPTIME"
window.ONEUPTIME.variables.environment; // current value, or "" if unset
window.ONEUPTIME.startDate; // ISO 8601 string, start of the dashboard's time range
window.ONEUPTIME.endDate; // ISO 8601 string, end of it
```

De widget laadt opnieuw telkens als het dashboard vernieuwt, dus een widget die zijn eigen gegevens ophaalt, houdt gelijke tred met het vernieuwingsinterval.

#### Machtigingen

**JavaScript uitvoeren** (standaard aan) voert je script uit. Zet het uit om alleen opmaak en stijlen weer te geven: het script wordt dan helemaal uit de widget weggelaten, in plaats van alleen geblokkeerd.

**Links in een nieuw tabblad openen** (standaard aan) laat links en `window.open` een browsertabblad openen. Links openen altijd in een nieuw tabblad; de widget kan het dashboard zelf nooit laten navigeren.

**Formulieren laten versturen** (standaard uit) laat een `<form>` in de widget verzenden.

Wie het dashboard kan bewerken, bepaalt wat deze widget uitvoert, en iedereen die het dashboard bekijkt, voert het uit: op een openbaar dashboard horen daar anonieme bezoekers bij. Behandel bewerktoegang tot een dashboard met een HTML-widget zoals je toegang tot elke andere code die je uitbrengt zou behandelen.

## Logs, traces en beveiliging

| Widget | Wat hij toont | Instellingen die ertoe doen |
| --- | --- | --- |
| **Logboekgrafiek** | Logvolume in de loop van de tijd, één reeks per ernst, als staven, lijnen of vlakken. | Ernstniveaus, tekst die de body bevat, attribuutfilters. |
| **Logstroom** | De nieuwste logregels die aan een filter voldoen. | Ernst, tekst die de body bevat, attribuutfilters zoals `@service.name:checkout`, hoeveel rijen. |
| **Tracegrafiek** | Aantal verzoeken, aantal fouten of responstijd (gemiddeld, minimum, maximum, P50 tot P99) in de loop van de tijd. | De metric, welke spans er tellen, en een attribuut om de reeksen op te splitsen. |
| **Tracelijst** | De nieuwste traces, met hun duur en status. | Status, hoeveel rijen. |
| **Tracetabel** | De belangrijkste spannamen, statussen of attribuutwaarden naar aantal verzoeken, met mediane, gemiddelde, minimale en maximale responstijden. | Waarop de rijen worden gegroepeerd, en welke spans er tellen. |
| **Beveiligingsgebeurtenissen** | De nieuwste beveiligingsgebeurtenissen, met ernst, gebeurtenisklasse en host. | Ernstniveaus, gebeurtenisklassen, tekst die het bericht bevat. |
| **Stroom van beveiligingsgebeurtenissen** | Een stroom van beveiligingsgebeurtenissen vanaf hun bron, via hun gebeurtenisklasse, naar hun ernst. | Ernstniveaus, hoeveel gebeurtenissen. |

De tracewidgets tellen alleen rootspans, net als de trace-verkenner, tenzij je onderliggende spans opneemt in hun instellingen. Een gangbaar patroon is een latentiegrafiek bovenaan met een lijst trage traces eronder.

## Incidenten, waarschuwingen en monitoren

| Widget | Wat hij toont | Filters |
| --- | --- | --- |
| **Incidentenlijst** | Incidenten met hun toestand en ernst. | Niet opgelost, bevestigd of opgelost; ernst, toestand, monitoren en labels. |
| **Waarschuwingslijst** | Waarschuwingen met hun toestand en ernst. | Niet opgelost, bevestigd of opgelost; ernst, toestand, monitoren en labels. |
| **Monitorlijst** | Monitoren met hun huidige status. | Operationeel of niet, status, monitortype en labels, of een **Labelvariabele** die kijkers in de werkbalk kiezen. |

Net als de meeste lijstwidgets kunnen deze drie een honingraat tekenen van cellen gekleurd naar status in plaats van een tabel: kies dat onder **Weergavemodus**. Ze tonen de huidige toestand, wat het tijdsbereik van het dashboard ook is.

## Serviceniveaudoelstellingen

### SLO

Eén serviceniveaudoelstelling (SLO), getekend als één getal of als een lijn in de loop van de tijd.

**Instellingen**: welke SLO, of de SLO die in een dashboardvariabele is gekozen; welke van de drie getallen (SLI, Error Budget Remaining of Burn Rate); weergave als Tile of als Grafiek; en een optionele titel.

- **Tegel** toont het huidige getal, plus een tweede regel als die er is: het doel onder de SLI, de resterende minuten onder het error budget. Een statuslabel kleurt het geheel.
- **Grafiek** tekent hetzelfde getal over het tijdsbereik van het dashboard, met het doel als stippellijn op de SLI-reeks. De geschiedenis wordt om de paar minuten weggeschreven door de evaluatieworker, dus een gloednieuwe SLO toont een lege grafiek totdat hij voor het eerst is geëvalueerd.

Gebruik hem als het dashboard antwoord geeft op "halen we wat we hebben beloofd?" in plaats van op "wat gebeurt er nu?".

De SLO-widget werkt op [openbare dashboards](/docs/dashboards/sharing). Wat er wordt gepubliceerd, zijn de kerncijfers van de SLO (de naam, het doel, de huidige SLI, het resterende error budget, de burn rate en de status), welke daarvan de widget ook tekent. De definitie blijft privé: de monitoren die hij bewaakt, de labels, de beschrijving, de query en het evaluatieschema worden nooit naar een openbare kijker gestuurd. Een Tile-widget publiceert alleen die huidige getallen; een Grafiek-widget publiceert ook de geschiedenis van de ene reeks die hij tekent, en verder niets.

### SLO List

Elke SLO met zijn status, SLI, error budget en burn rate, met het minste resterende budget bovenaan. Filter hem op status of labels, of met een **Labelvariabele** die kijkers in de werkbalk kiezen. [SLO-metrics en -dashboards](/docs/slo/metrics) laat beide SLO-widgets in actie zien.

## Productanalyse

| Widget | Wat hij toont |
| --- | --- |
| **Trechter** | Een trechter die is opgeslagen op de pagina **Trechters** van een RUM-applicatie: van de mensen die de eerste stap deden in het tijdsbereik van het dashboard, hoeveel er doorgingen naar elke volgende stap. |
| **Gebruikersretentie** | Een retentietabel die is opgeslagen op haar pagina **Gebruikersretentie**: mensen gegroepeerd naar wanneer ze haar startgebeurtenis voor het eerst deden, en het aandeel van elke groep dat in elk tijdvak daarna terugkwam, met **Alle cohorten** erboven. |

Sla de trechter of de retentietabel eerst op haar pagina op (zie [Opgeslagen trechters en retentietabellen](/docs/rum/product-analytics#opgeslagen-trechters-en-retentietabellen)) en kies hem dan in de instellingen van de widget. De widget neemt zijn naam als titel, tenzij je hem er een geeft, en leest hem bij elke verversing opnieuw, zodat een wijziging die op de pagina is opgeslagen op het dashboard verschijnt. **Openen in Trechters** of **Openen in Gebruikersretentie** opent hem op zijn pagina, in het tijdsbereik van het dashboard. Hem zien vraagt wat de pagina zien vraagt. Een openbaar dashboard toont alleen zijn titel: zijn cijfers tellen de eindgebruikers van je applicatie. Is de widget te smal voor alle perioden van zijn tabel, dan toont hij de eerste die passen en staat onder de tabel hoeveel er nog zijn; ook die regel opent de tabel op zijn pagina.

## Infrastructuur

Elk van deze widgets toont de resources die een agent of een collector aan OneUptime rapporteert. Verfijn ze in hun filters op cluster, host of naamruimte, en toon ze als lijst of als honingraat.

| Groep | Widgets | Gevuld door |
| --- | --- | --- |
| **Hosts** | **Hosts**, met hun verbindingsstatus, OS, CPU en geheugen | De collector op elke host: zie [Wat als host telt](/docs/telemetry/hosts#wat-als-host-telt) |
| **Kubernetes** | **Pods**, **Knooppunten**, **Naamruimten**, **Implementaties**, **StatefulSets**, **DaemonSets**, **Taken**, **CronJobs** | De [Kubernetes-agent](/docs/monitor/kubernetes-agent) |
| **Docker** | **Hosts**, **Containers**, **Images**, **Netwerken**, **Volumes** | De Docker-agent |
| **Docker Swarm** | **Knooppunten**, **Services** | De Docker Swarm-agent |
| **Podman** | **Hosts**, **Containers**, **Images**, **Netwerken**, **Volumes** | De Podman-agent |
| **Proxmox** | **Knooppunten**, **Gasten** | De Proxmox-agent |
| **VMware** | **Hosts**, **Virtuele machines** | De VMware-agent, of een vCenter die je koppelt |
| **XCP-ng** | **Hosts**, **VM's** | De XCP-ng-agent |
| **Ceph** | **OSD's**, als muur gekleurd naar toestand, en **Pools** | De Ceph-agent |
| **Opslagarrays** | **Volumes**, en **Hardware** als muur gekleurd naar status | De Opslagarray-agent |
| **Cloudkosten** | **Cloudkosten**, een totaal, een uitsplitsing of een trend van de uitgaven | De kosten die uw [cloudaccounts](/docs/telemetry/cloud-accounts) melden |

Gebruik ze voor één pagina die de toestand van je infrastructuur combineert met de telemetrie van de workloads die erop draaien. De widget Cloudkosten is geen lijst: zie [Kosten van de cloud](#kosten-van-de-cloud).

### Network Map

Je netwerksites getekend op de wereldkaart, elk vastgezet op zijn eigen breedte- en lengtegraad en gekleurd naar hoe het ermee staat. Sites die dicht bij elkaar liggen, delen een markering met het aantal erin. Wijs een markering aan om te lezen hoe het met elk van de sites erin staat, de slechtste eerst. Klik erop om de site te openen of, als er meerdere in zitten, om er een uit de lijst te kiezen. Op een openbaar dashboard zegt een markering hetzelfde en opent geen pagina.

Een markering is rood als een site erin offline is, amber als er geen offline is maar er wel een verminderd werkt, groen als elke site erin die een status heeft operationeel is, en grijs als nog geen ervan een status heeft. Een site zonder status verandert de kleur van een markering nooit: wijs de markering aan om te lezen hoeveel van haar sites er nog geen hebben. De legenda onder de kaart noemt de kleuren, en de (i) aan het eind zegt wanneer een markering welke krijgt.

De kaart kadert zichzelf op de sites die hij heeft getekend: een netwerk binnen één land vult het kader met dat land, een netwerk verspreid over continenten opent op de hele wereld. Dichtbij genoeg tekent hij ook de grenzen van staten en provincies. Er zijn geen knoppen om te zoomen of te pannen: een dashboardtegel is een plaatje, en de pagina Network Map onder Network is waar je inzoomt en door de hiërarchie loopt.

Boven de kaart staat hoeveel sites er offline zijn en hoeveel er verminderd werken, omdat een rood puntje van twee pixels tussen tweehonderd groene niet iets is wat iemand op dashboardafstand leest. Eronder zegt een dekkingsregel wat de kaart niet toont: sites zonder coördinaten, en of het maximum aantal rijen is bereikt.

**Instellingen**: titel, kaart- of lijstweergave, maximaal aantal getekende sites, of sitenamen worden getoond, en filters op sitetype en status. Sitenamen verdwijnen automatisch als de kaart te vol wordt om ze te lezen; de tooltip noemt nog steeds elke markering.

Een site verschijnt alleen als hij coördinaten heeft. Voeg breedte- en lengtegraad toe aan de site (of importeer ze uit een CSV) om hem vast te zetten.

## Kosten van de cloud

### Cloudkosten

Wat uw clouds kosten, naast de services die het uitgeven, voor de periode van het dashboard. De widget leest dezelfde cijfers als **Cloud → Uitgaven → Kosten** en de pagina van een kostengroep, op dezelfde dagen.

- **Dekt**: alle accounts, één **Account**, een **Kostengroep** of een **Kostenweergave**. Kies het account, de groep of de weergave in de instelling eronder.
- **Tonen**: een totaal tegenover de periode ervoor, een uitsplitsing van de grootste delen of een trend van de uitgaven per dag.
- **Uitsplitsen naar**: services, regio's, accounts of resources. De uitsplitsing van een kostenweergave toont haar groepen, en wat geen groep opneemt.
- **Kostenbasis**: gefactureerd, geamortiseerd of netto. Leeg is het die van het project, waarmee Kosten opent.

De cijfers staan in de valuta waarin Kosten ze toont: die waarin de meeste van uw accounts worden gefactureerd, of Amerikaanse dollars waar hun clouds er genoeg van omrekenen. Om de widget te zien is nodig wat nodig is om Kosten te zien: ieder ziet wat hij mag lezen. Een openbaar dashboard toont alleen de titel. Zie [Cloudkosten en besparingen](/docs/telemetry/cloud-costs#rapporten-en-exports) voor rapporten en exports van dezelfde cijfers.

## Externe gegevensbronnen

De groep Externe gegevensbronnen tekent een **Grafiek**, een **Waarde**, een **Meter** of een **Tabel** uit een systeem dat niet van OneUptime is: Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch of elke REST-API. Je koppelt het systeem één keer, en schrijft daarna de query van elke widget in de eigen taal van dat systeem. [Externe gegevensbronnen](/docs/dashboards/data-sources) laat zien hoe. Een waarde en een tabel kunnen ook [waardetoewijzingen](#waardetoewijzingen) hebben, en een waarde en een grafiek kunnen [een monitor volgen](#een-monitor-volgen).

## Lijsten en tabellen sorteren

Klik op de kop van een kolom om een lijst of tabel erop te sorteren: een eerste klik sorteert zoals de tabel hieronder zegt, de volgende klik andersom, en die daarna zet de widget terug in zijn eigen volgorde. Op de kolom waarop de widget al gesorteerd is, draait een klik de volgorde om. Een pijl markeert de kolom waarop de rijen gesorteerd zijn.

| Kolom | Eerste klik | Volgende klik |
| --- | --- | --- |
| Een status, toestand of ernst | Slechtste eerst | Beste eerst |
| Een tijd | Nieuwste eerst | Oudste eerst |
| Een getal | Hoogste eerst | Laagste eerst |
| Tekst | A tot Z | Z tot A |

Slechtste volgt de eigen volgorde van je project: een monitorstatus op zijn prioriteit, de ernst en toestand van een incident of waarschuwing op de volgorde waarin je ze bijhoudt, en een resource die uitgevallen, niet gereed of uitgeschakeld is vóór een gezonde. De fase van een pod sorteert Failed, dan Unknown, dan Pending, dan Running en Succeeded. De SLI en het foutbudget van een SLO, en de VMID van een Proxmox-gast, sorteren de laagste eerst.

De hele lijst wordt gesorteerd, niet alleen de rijen op het scherm: een lijst die 25 rijen toont, gesorteerd met de slechtste eerst, toont de 25 slechtste van allemaal. Rijen die gelijk eindigen, houden de eigen volgorde van de widget. Een kolom waarop een lijst niet als geheel gesorteerd kan worden, zoals het bericht van een beveiligingsgebeurtenis, sorteert niet.

### Je eigen sortering

Je sortering is alleen van jou: je browser onthoudt hem voor die widget op dat dashboard, zodat herladen of een wandscherm dat herstart hem behoudt, en niemand anders hem ziet. De klik die de widget terugzet in zijn eigen volgorde, vergeet je sortering, en de widget volgt daarna zijn eigen volgorde, ook als een bewerker die later verandert.

### De volgorde die iedereen ziet

Om de volgorde in te stellen waarin een widget voor iedereen opent, bewerk je hem en kies je de volgorde onder **Sorteren**, of klik je op een kolomkop in zijn **Live Preview**, en klik je daarna op **Wijzigingen opslaan**. Je ziet de nieuwe volgorde meteen; wie de widget zelf gesorteerd heeft, houdt zijn sortering.

De dashboardsjablonen openen hun lijsten van hosts, nodes, pods, Swarm-services en netwerkapparaten met de slechtste eerst.

Via de API en Terraform is de volgorde de `arguments.sort` van de widget: een kolom en een richting, bijvoorbeeld `status:desc`. Een lijstwidget weigert een kolom die hij niet heeft, en de fout noemt de sorteringen die hij heeft.

## Op een openbaar dashboard

Een [openbaar dashboard](/docs/dashboards/sharing) tekent de meeste widgets voor zijn bezoekers, en elk toont alleen wat hij moest tonen. Een paar kunnen niet worden weergegeven zonder aangemelde sessie:

- **Logboekgrafiek**, **Tracegrafiek**, **Tracetabel**, **Beveiligingsgebeurtenissen**, **Stroom van beveiligingsgebeurtenissen**, **Trechter**, **Gebruikersretentie** en **Cloudkosten** melden op hun plek dat ze niet beschikbaar zijn op openbare dashboards.
- De widgets van Externe gegevensbronnen tonen hun gegevens wanneer ze **Metrieken van dit project (PromQL)** lezen, nooit hun query's. Een widget met een externe gegevensbron wordt helemaal weggelaten uit een openbaar dashboard.
- Een widget die [een monitor volgt](#een-monitor-volgen) toont bezoekers de naam en de kleur van de status zolang de monitor niet operationeel is, en verder niets over de monitor.
- Een kolom die verborgen is in een tabel van de groep Externe gegevensbronnen wordt nooit naar bezoekers gestuurd, ook niet als de tabel erop is gesorteerd.

## Als een widget niet kan worden weergegeven

Een widget die niet kan worden getekend, toont **Deze widget kon niet worden weergegeven** op zijn eigen plek, en de rest van het dashboard blijft werken. Dat gebeurt als OneUptime geen widget van dat type heeft (een die is verwijderd, verkeerd gespeld toen het dashboard via de API werd geschreven, of toegevoegd door een nieuwere versie), of als de widget faalt tijdens het tekenen, bijvoorbeeld omdat zijn opgeslagen instellingen onvolledig zijn.

Als je het dashboard kunt bewerken, klik je op de widget op **Widget bewerken**. Het dashboard schakelt naar bewerkmodus met de instellingen van die widget open: herstel ze, of klik op **Widget verwijderen**, en daarna op **Wijzigingen opslaan**. Een widget die faalde tijdens het tekenen, biedt ook **Opnieuw proberen**, en wordt opnieuw getekend bij de volgende automatische vernieuwing of als je het tijdsbereik wijzigt.

Bezoekers van een openbaar dashboard krijgen alleen te horen dat de widget niet kon worden weergegeven.

## Volgende stappen

:::cards
- [Dashboard-variabelen en filters](/docs/dashboards/variables): Laat kijkers de widgets op een service, een host of een klant richten.
- [Externe gegevensbronnen](/docs/dashboards/data-sources): Grafieken uit Prometheus, SQL, Loki en meer naast je eigen gegevens.
- [Een dashboard maken](/docs/dashboards/authoring): Widgets toevoegen, schikken en opslaan.
- [Delen en publieke dashboards](/docs/dashboards/sharing): Deel het dashboard buiten je team.
:::
