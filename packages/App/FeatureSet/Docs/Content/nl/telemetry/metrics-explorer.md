# Metriekverkenner

Metrieken zijn de getallen die uw services en infrastructuur in de loop van de tijd melden: aantallen verzoeken, latenties, CPU, wachtrijdiepte. De metriekverkenner toont elke metriek die uw project ontvangt, zet er elke willekeurige van in een grafiek, combineert ze met formules en maakt van een grafiek een monitor of een dashboardwidget.

:::cards
- [Een metriek vinden](#een-metriek-vinden): De lijst met metrieknamen doorzoeken.
- [Een metriek in een grafiek zetten](#een-metriek-in-een-grafiek-zetten): Een query aggregeren, filteren en groeperen.
- [Query's combineren met een formule](#querys-combineren-met-een-formule): Foutpercentages en andere verhoudingen.
- [Gebruiken wat u in een grafiek zette](#gebruiken-wat-u-in-een-grafiek-zette): Een monitor, een dashboardwidget of een link.
- [Metrieken verbeteren en ontbrekende toevoegen met AI](#metrieken-verbeteren-en-ontbrekende-toevoegen-met-ai): Pull requests die uw metrieken verbeteren en de metrieken toevoegen die een service mist.
:::

## Hoe de verkenner werkt

De verkenner heeft twee niveaus. Het tabblad **Kijker** toont de metrieken die uw project ontvangt. Klik op een metriek, en de metriekverkenner opent met een query ervoor: een metriek, hoe die geaggregeerd wordt, en hoe die gefilterd en gegroepeerd wordt. Elke query is een variabele, `a`, `b` enzovoort, die een formule kan gebruiken.

```mermaid title="Van metriekquery's naar een grafiek, een monitor of een dashboard"
flowchart TB
    a["Query a: verzoeken,<br/>geaggregeerd met Sum"] --> f["Formule:<br/>$b / $a * 100"]
    b["Query b: fouten,<br/>geaggregeerd met Sum"] --> f
    f --> chart["Grafiek: foutpercentage<br/>in procenten"]
    chart --> monitor["Een metriekmonitor"]
    chart --> dash["Een dashboardwidget"]
```

De verkenner heeft zes tabbladen:

| Tabblad | Waarvoor het dient |
| --- | --- |
| **Kijker** | De lijst met metrieken, elk met een kleine grafiek en de laatste waarde. Opent op het afgelopen uur. |
| **Inzichten** | Welke services metrieken melden, en hoeveel. |
| **AI** | De problemen die OneUptime in uw metrieken vindt (te veel waarden, histogram-buckets die niet passen, ontbrekende metrieken), en wat OneUptime AI eraan deed. Zie [Metrieken verbeteren en ontbrekende toevoegen met AI](#metrieken-verbeteren-en-ontbrekende-toevoegen-met-ai). |
| **PromQL** | Bevraag uw metrieken met PromQL, de querytaal van Prometheus, en koppel Grafana eraan. Zie [Metrieken bevragen met PromQL](/docs/telemetry/promql). |
| **Installatiegids** | Hoe u metrieken verstuurt met OpenTelemetry, met een van uw ingestiesleutels. |
| **Instellingen** | **Pipelineregels** en **Opnameregels**: wat er met metrieken gebeurt als ze binnenkomen. |

## Voordat u begint

- **Binnenkomende metrieken.** Stuur ze met [OpenTelemetry](/docs/telemetry/open-telemetry), of vanuit een agent zoals de [OpenTelemetry-collector voor hosts](/docs/telemetry/host-otel-collector) of de [Kubernetes-agent](/docs/telemetry/kubernetes-agent). Tot de eerste gegevens binnenkomen, biedt deze pagina **Begeleide installatie** aan, dat u van uw eerste logboeken, metrieken en traces naar waarschuwingen daarop leidt, naast **Je eerste metrieken sturen**, de installatiegids alleen.
- **Een rol die telemetrie mag lezen.** Projecteigenaar, Projectbeheerder, Projectlid, Kijker, Telemetriebeheerder, Telemetrielid of Telemetriekijker, of een aangepaste rol met de machtiging Read Metrics. Zie [Telemetrie](/docs/permissions/index#telemetrie) voor welke metrieken die rol leest.

## Een metriek vinden

Ga naar **Producten → Observability → Metrieken**. De **Kijker** toont elke metriek die uw project heeft ontvangen, op naam, elk met een kleine grafiek van het tijdsbereik en de laatste waarde.

- Zoek namen met losse woorden of `name:`, bijvoorbeeld vindt `name:http.server` de metriek `http.server.request.duration`. Zie [Zoeksyntaxis](/docs/telemetry/search-syntax#metrieken).
- Filter in de zijbalk op **Service** om alleen de metrieken van één service te zien. Klik op het minteken naast een service om juist de metrieken te verbergen die hij rapporteert.
- Klik op een metriek om die in de metriekverkenner in een grafiek te zetten.

## Een metriek in een grafiek zetten

:::steps
### De metriek openen

Klik op de metriek in de **Kijker**. De verkenner opent met één query, `a`, voor het tijdsbereik en de filters van de lijst.

### Kiezen hoe u aggregeert

Kies onder **Aggregeren op** hoe de waarden in elk punt van de grafiek worden gecombineerd: Avg, de standaard, Sum, Min, Max, Count, of een percentiel, P50, P75, P90, P95 of P99. Een percentiel van een histogrammetriek, zoals de duur van een verzoek, wordt berekend uit de buckets.

### Filteren en groeperen

Open **Filters en groepering**. **Filteren op attributen** houdt de datapunten waarvan de attributen overeenkomen, zoals één `http.route`, en **Groeperen op** tekent één lijn per waarde van de attributen die u kiest, zoals één lijn per host.

### De grafiek aanpassen

Open **Weergave-instellingen** om het **Grafiektype** te kiezen (lijn, vlak of staaf), een **Waarschuwingsdrempel** en een **Kritieke drempel** in de grafiek te tekenen, of **Omzetten naar snelheid per seconde** aan te zetten.
:::

> [!TIP]
> Een teller die alleen maar stijgt, zoals `system.disk.io`, leest het best als snelheid. Zet **Omzetten naar snelheid per seconde** aan om te tonen hoe snel hij verandert in plaats van zijn lopende totaal; de verkenner stelt dat voor als hij zo'n teller herkent.

Een histogram, zoals de duur van een verzoek, wordt gelezen uit wat er in elke stap van de grafiek is gemeten, ook wanneer uw service lopende totalen verstuurt, zoals OpenTelemetry-SDK's en Prometheus doen als hun niets anders is gezegd. Het gemiddelde, het aantal en de percentielen van een stap zijn die van de verzoeken in die stap, en een stap zonder verzoek heeft geen gemiddelde en geen percentiel. **Count** met **Omzetten naar snelheid per seconde** toont verzoeken per seconde. Een lopend totaal bevat de laagste en de hoogste waarde van een stap niet, dus **Min** en **Max** lezen die uit de buckets die erin zijn gevuld, zo nauwkeurig als de buckets zijn.

Elke query tekent zijn eigen grafiek. Om een query in dezelfde grafiek als de vorige te tekenen, zet u **Over de vorige query leggen** aan in de **Weergave-instellingen** ervan.

Een over elkaar gelegde grafiek leest zijn linker waardeas in de eenheid van zijn eerste query, en rekent een query in een andere eenheid van dezelfde soort daarin om, zoals megabytes in een grafiek in gigabytes. Een query in een eenheid van een andere soort, zoals bytes in een grafiek in procenten, wordt tegen een tweede waardeas aan de rechterkant van de grafiek getekend, in zijn eigen eenheid, en de legenda onder de grafiek zegt tegen welke as elke reeks wordt getekend. Alleen een derde soort eenheid past op geen van beide assen: die wordt op een eigen schaal getekend, zonder as, en de grafiek en de schakelaar zeggen dat allebei. Lees de waarden af in de legenda en de tooltip.

## Query's combineren met een formule

:::steps
### De query's toevoegen

Klik op **Metriek toevoegen** voor elke metriek die u nodig hebt. De nieuwe query's heten `b`, `c` enzovoort.

### Een formule toevoegen

Klik op **Formule toevoegen** en schrijf de **Formule** met de variabelen van de query's, de operatoren `+`, `-`, `*`, `/`, `%` en `^`, en haakjes. Voor een foutpercentage schrijft u `$b / $a * 100`.
:::

Een variabele mag met of zonder `$` worden geschreven, in hoofdletters of kleine letters. Een formule die een query noemt die u niet hebt gedefinieerd, meldt dat in plaats van te tekenen.

Een query die telt wat er gebeurde, de som of het aantal van een teller of een histogram, heeft geen datapunt in een stap waarin niets gebeurde, dus leest een formule hem daar als 0: `$b / $a * 100` tekent 0 in een stap zonder mislukking. Een meter, een gemiddelde of een percentiel zonder datapunt is onbekend, en de formule laat die stap weg. Ze laat ook een stap weg waarin geen van haar query's een datapunt heeft, en een stap die minder dan een minuut geleden eindigde, waarvan de laatste datapunten nog onderweg kunnen zijn.

Een reeks die een collector als verouderd heeft gemarkeerd, omdat de scrape mislukte of de reeks verdwenen is, heeft vanaf dat moment tot haar volgende waarde geen datapunt. Een grafiek toont daar een gat, nooit een 0, en een gemiddelde, een minimum of een aantal van de stap leest alleen de echte waarden.

## Rond een grafiek verkennen

De knoppen boven de grafieken werken met het tijdsbereik dat u bekijkt:

| Knop | Wat hij doet |
| --- | --- |
| **Logboeken** | Opent de [Logboekverkenner](/docs/telemetry/logs-explorer) voor dit tijdsbereik en uw filters. |
| **Traces** | Opent de [Traceverkenner](/docs/telemetry/traces-explorer) voor dit tijdsbereik en uw filters. |
| **Onderzoeken** | Opent een zijpaneel met de logboeken, traces en uitzonderingen van dit tijdsbereik. |
| **Gebeurtenissen** | Markeert de incidenten en waarschuwingen van dit tijdsbereik in de grafieken. |
| **Compare** | Tekent de vorige periode als stippellijn in elke grafiek, zodat u ziet wat er veranderde. |

Sleep over een grafiek om op een moment in te zoomen, en dubbelklik om weer uit te zoomen: zie [Inzoomen op een tijdsbereik](/docs/telemetry/charts-and-time-ranges).

## Gebruiken wat u in een grafiek zette

- **Acties → Monitor maken vanuit deze weergave** opent een nieuwe metriekmonitor waarin deze query's en formules al zijn ingevuld. Zie [Metrics-monitor](/docs/monitor/metrics-monitor).
- **Acties → Toevoegen aan dashboard** voegt de grafiek toe aan een dashboard naar keuze. U hebt toestemming nodig om dat dashboard te bewerken.
- **Link kopiëren** kopieert een link naar precies deze weergave: query's, formules en tijdsbereik.
- **Opgeslagen weergaven** bewaart de weergave onder een naam voor iedereen in het project. De **Kijker** heeft eigen opgeslagen weergaven, voor zijn zoekopdracht en filters. Opgeslagen weergaven werken zoals in de [Logboekverkenner](/docs/telemetry/logs-explorer#een-weergave-opslaan).

## Inzichten in metrieken

Het tabblad **Inzichten** telt de metrieken in een tijdsbereik: **Actieve metrieken**, **Rapporterende services** en het gemiddelde per service. Het deelt de metrieken in categorieën in en toont de services die ze melden. Bevat een tijdsbereik te veel om in één keer te tellen, dan beschrijft het tabblad het nieuwste deel en vermeldt het vanaf wanneer.

## Metrieken verbeteren en ontbrekende toevoegen met AI

Elk uur doorzoekt OneUptime de metrieken die uw services in het afgelopen uur hebben verstuurd op metrieken die te veel waarden vastleggen, histogrammen waarvan de buckets niet passen en drukke services die geen metrieken voor hun verzoeken versturen. Wat het vindt, legt het vast als AI-inzichten, met het bewijs. Daarna onderzoekt OneUptime AI elk ervan en opent een pull request die het oplost wanneer oplossen aan staat. Er wordt nooit iets samengevoegd: uw team beoordeelt elke pull request.

Elk uur leest OneUptime tot 10 van de metrieken grondig waarvoor uw services minstens 1.000 datapunten verstuurden, en legt vier soorten bevindingen vast:

| Bevinding | Wanneer OneUptime die vastlegt | De pull request |
| --- | --- | --- |
| **Hoge cardinaliteit** | Een attribuut dat de code op een van die metrieken zet, kreeg in het uur 1.000 of meer waarden, zoals gebruikers-ID's of volledige URL's, zodat elke waarde een eigen reeks is. Of 50 of meer metrieknamen van een service zijn één naam met telkens een andere ID erin. | Legt de waarde niet meer vast op de metriek, of haalt de ID's uit de namen. |
| **Verkeerde histogram-buckets** | Een van die metrieken is een histogram dat 1.000 of meer waarden vastlegde, waarvan 90% of meer in de kleinste bucket viel of boven de grootste, of het heeft geen buckets, zodat de percentielen niet van elkaar te onderscheiden zijn. | Geeft het histogram buckets die bij de waarden passen, of corrigeert de eenheid. |
| **Ontbrekende metrieken** | Een service verstuurde in het uur 1.000 of meer spans en heeft nog nooit een metriek verstuurd. | Voegt het aantal verzoeken, de fouten en de duur van de drukste bewerkingen toe als metrieken. |
| **Ontbrekende verzoekmetrieken** | Een service verstuurde in het uur 1.000 of meer spans, en ook metrieken, maar heeft nog nooit een verzoekmetriek verstuurd voor de HTTP-verzoeken, RPC-aanroepen of berichten die ze afhandelt, zoals `http.server.request.duration`. | Voegt die verzoekmetrieken toe, met de OpenTelemetry-instrumentatie van haar framework. |

Hebben meer metrieken zoveel datapunten, dan gaan de volgende uren verder met de metrieken die het langst geleden zijn gelezen, en een metriek die nog niet is gelezen komt eerst. Metrieken waarvan de namen alleen in een ID verschillen, worden als één gelezen. **Ontbrekende metrieken** en **Ontbrekende verzoekmetrieken** worden elk voor hoogstens drie services per uur vastgelegd, en de volgende uren gaan verder met de andere.

Een bevinding slaat nooit de waarden van een attribuut op: alleen de naam van het attribuut, hoeveel waarden het kreeg en hoe ze eruitzien.

### Inschakelen

**Metrieken → AI → Instellingen** bevat twee schakelaars: **Metriekproblemen en ontbrekende metrieken vinden**, standaard aan voor elk project (alleen-lezen; wijzigt geen code), en **Metrieken verbeteren en ontbrekende toevoegen met pull requests**, uit totdat u deze aanzet. Staat **AI inschakelen** uit, dan worden problemen in uw metrieken nog gevonden, maar doet OneUptime AI er niets mee. Om pull requests te openen heeft OneUptime AI een repository nodig die in [Code](/docs/ai/ai-agent) is gekoppeld: de pagina zegt eerst wat ontbreekt. De code van elke repository wordt gewijzigd op de Runner die de repository in Code kiest.

OneUptime AI opent zelf maximaal 5 pull requests per dag (UTC), voor alle telemetrie die het oplost samen, één per bevinding, en nooit meer dan de limiet van een repository voor open AI-pull requests.

### AI-regels

Zonder regel onderzoekt OneUptime AI elk probleem in uw metrieken meteen en opent voor elk probleem dat het kan oplossen een pull request zolang oplossen aan staat. De **AI-regels** onder **Meer instellingen** beperken dat, in drie stappen:

| Stap | Wat die beslist |
| --- | --- |
| **Overeenkomst** | Welke services: de gekozen services, die met bepaalde labels of die waarvan de naam bij een patroon past. |
| **Onderzoeken** | **Meteen**, of **Alleen als het na een wachttijd nog gevonden wordt**: een probleem dat tijdens de wachttijd verdwijnt, wordt niet onderzocht. |
| **Herstel** | **Niet herstellen**, **Eerst om goedkeuring vragen** of **Herstellen zonder te vragen**. Eerst vragen laat de pull request aan een persoon over: de bevinding biedt **Oplossen met AI** aan. |

Onder **Meer velden** kiest een regel de coderepositories, de MCP-servers en de LLM-provider die OneUptime AI ervoor mag gebruiken. Is er niets gekozen, dan mag het ze allemaal gebruiken, en de standaard-LLM-provider van het project. De **AI-context** van de regel bevat [notities over waar hij op van toepassing is](/docs/ai/ai-context#de-eigen-notities-van-een-ai-regel), die OneUptime AI na die van het project leest.

### Zien wat het deed

- **Metrieken → AI → Inzichten** toont wat OneUptime vond, elke bevinding met haar bewijs en **Openen in Metrieken**, dat haar metriek voor haar service opent, uit het uur waarin ze werd gevonden. Een service zonder metrieken, of zonder metrieken voor haar verzoeken, biedt in plaats daarvan **Openen in Traces** aan: de spans die haar metrieken zouden meten.
- **Metrieken → AI → Activiteit** toont elk onderzoek en elke pull request, nieuwste eerst, met hoe elk ervoor staat en wat elk onderzoek vond. Een pull request zegt hoe de taak ervan nu in Code staat: een fix die na een mislukking met Opnieuw proberen nog eens is gevraagd, staat niet langer als mislukt en noemt de pull request die hij opende.
- In Code zegt de taak dat OneUptime haar startte, met een link naar haar bevinding, en de pull request zegt waarom hij werd geopend.

### Verzoekmetrieken vastleggen zonder code te wijzigen

Een bevinding **Ontbrekende metrieken** of **Ontbrekende verzoekmetrieken** biedt naast **Oplossen met AI** ook **Zonder code te wijzigen** aan: de OpenTelemetry Collector waar uw traces doorheen gaan, legt er de verzoekmetrieken uit vast. **Collectorstap tonen** geeft de regels die u toevoegt, `spanmetrics` als exporter van de traces-pipeline en als receiver van de metrics-pipeline:

```yaml title="otel-collector-config.yaml"
connectors:
  spanmetrics:
    histogram:
      unit: s
    aggregation_temporality: AGGREGATION_TEMPORALITY_DELTA

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [batch]
      exporters: [otlphttp, spanmetrics]
    metrics:
      receivers: [otlp, spanmetrics]
      processors: [batch]
      exporters: [otlphttp]
```

Start de collector opnieuw. Elke service waarvan de traces erdoorheen gaan, verstuurt dan `traces.span.metrics.calls` en `traces.span.metrics.duration` (in seconden) per bewerking, spansoort en status, en OneUptime vindt het probleem niet meer, dus los de bevinding op. De connector telt elke span die de collector ontvangt, ook spans die een sampler later laat vallen. Een service die rechtstreeks naar OneUptime stuurt, heeft eerst een collector ervoor nodig: zie [Via een OpenTelemetry Collector sturen](/docs/telemetry/open-telemetry#via-een-opentelemetry-collector-sturen).

## Wat er met metrieken gebeurt als ze binnenkomen

**Metrieken → Instellingen → Pipelineregels** wijzigt metrieken als ze binnenkomen, voordat ze worden opgeslagen. Regels lopen in de volgorde van de lijst, die u wijzigt door te slepen; een regel voor één service loopt vóór de regels voor alle services.

| Regeltype | Wat het doet |
| --- | --- |
| Filter (allowlist) | Houdt alleen de overeenkomende datapunten en gooit de rest weg. |
| Verwijderen | Gooit de overeenkomende datapunten weg. |
| Metriek hernoemen | Geeft de metriek een andere naam. |
| Kenmerk hernoemen | Geeft de sleutel van een attribuut op overeenkomende datapunten een andere naam. |
| Attribuut toevoegen | Voegt een attribuut toe aan overeenkomende datapunten. |
| Kenmerk verwijderen | Haalt een attribuut weg, zoals een met te veel waarden om nuttig te zijn. |
| Kenmerk weglakken | Vervangt de waarde van een attribuut door een plaatshouder. |
| Voorbeeld | Houdt een percentage van de overeenkomende datapunten. |

Een regel werkt op elk datapunt, of alleen op de datapunten waarop zijn filters passen. Een filter vergelijkt de naam van de metriek of één attribuut met een waarde of een reguliere expressie, of vraagt met **Komt overeen met patroontype** of het een e-mailadres, een creditcardnummer, een socialezekerheidsnummer, een telefoonnummer, een IP-adres, een postcode of een coördinaat bevat, gevonden zoals een opschoonregel voor logs of traces met dat **Patroontype** het vindt, onder de sleutel van het attribuut: een nationaal telefoonnummer alleen onder `user.phone` is er een, en net zo een Amerikaanse ZIP-code alleen onder `address.zip`. Een attribuut dat een lijst of een map bevat, wordt gelezen als de JSON-tekst waarin het is opgeslagen, door **Komt overeen met patroontype** en door een reguliere expressie, zodat een telefoonnummer dat als getal is verzonden in `[{"system": "phone", "value": 2012345678}]` er een is. De regel **Kenmerk weglakken** die [Gegevensbeveiliging](/docs/data-security/telemetry) maakt voor een IP-adres, een e-mailadres, een kaartnummer, een telefoonnummer, een socialezekerheidsnummer, een postcode of een precieze locatie in een attribuut, gebruikt het. Een regel Verwijderen, Kenmerk verwijderen of Kenmerk weglakken, die gegevens verbergt, past zijn reguliere expressie ook toe op een waarde die gelezen wordt zoals Gegevensbeveiliging haar leest: met de procent-escapes gelezen, zoals een formulier de querystring van een URL schrijft, met een plusteken voor elke spatie, met de cijfers van elk schrift gelezen als ASCII-cijfers, met de tekens en scheidingstekens op volle breedte van een nummer en de andere streepjes tussen zijn cijfers gelezen als ASCII-tekens, en met letters op volle breedte gelezen als ASCII-tekens. De andere regels passen hem toe op de waarde zoals ze geschreven is.

**Metrieken → Instellingen → Opnameregels** berekent elke minuut nieuwe metrieken uit andere metrieken. Zie [Opnameregels voor logboeken](/docs/telemetry/log-recording-rules) voor hoe opnameregels werken. Een regel leest een histogram, een exponentieel histogram of een summary aan de hand van de afzonderlijke metingen, net als een grafiek van dezelfde metriek: **Aantal** is hoeveel het er waren, **Gemiddelde** is hun som gedeeld door hun aantal, en **Minimum** en **Maximum** zijn de kleinste en de grootste ervan, voor zover de datapunten die noemen. Een regel die via de API is gemaakt, kan ook een percentiel vastleggen, `P50`, `P75`, `P90`, `P95` of `P99`, dat wordt berekend uit de buckets of uit de kwantielen van een summary.

## Problemen oplossen

:::details De grafiek van een teller stijgt alleen maar
Het is een cumulatieve teller. Zet **Omzetten naar snelheid per seconde** aan in de **Weergave-instellingen** van de query.
:::

:::details De lijst meldt dat er geen metrieken zijn gevonden
Wis eerst uw zoekopdracht en uw filterchips. Is de lijst dan nog leeg, dan heeft nog geen enkele metriek OneUptime bereikt: vergelijk uw configuratie met de **Installatiegids**.
:::

:::details De metrieken van een service ontbreken
Filter de **Kijker** op die **Service** en vergroot het tijdsbereik. Ontbreken ze nog steeds, dan laat het bereik van uw rol die service misschien buiten beschouwing: zie [Telemetrie](/docs/permissions/index#telemetrie).
:::

## Volgende stappen

:::cards
- [Metrics-monitor](/docs/monitor/metrics-monitor): Een melding krijgen als een metriek een drempel overschrijdt.
- [Een dashboard maken](/docs/dashboards/authoring): Uw grafieken naast elkaar zetten.
- [Zoeksyntaxis](/docs/telemetry/search-syntax): Elk filter dat het zoekvak begrijpt.
:::
