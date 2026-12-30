# Logs-monitor

Een logs-monitor telt binnen een tijdvenster de logs die uw services naar OneUptime sturen en die aan uw filters voldoen (tekst, ernst, service, attributen). Wanneer het aantal aan uw criteria voldoet, wijzigt hij de status van de monitor, maakt hij een waarschuwing aan of meldt hij een incident. Gebruik hem om een piek in fouten op te merken, een specifiek foutbericht, of een service die geen logs meer schrijft.

:::cards
- [De monitor maken](#een-logs-monitor-maken): Kies welke logs u telt en wanneer u wordt gewaarschuwd.
- [Hoe hij wordt geëvalueerd](#hoe-hij-wordt-geëvalueerd): Het tijdvenster, de telling en de cyclus van één minuut.
- [Criteria](#criteria): Drempels, anomaliedetectie en de standaardwaarden.
- [Waarschuwingen per groep](#waarschuwingen-per-groep-group-by): Eén waarschuwing per tunnel, gebruiker of interface.
:::

## Hoe het werkt

```mermaid title="Elke minuut telt en controleert een logs-monitor"
flowchart TB
    App["Uw services"] -->|OpenTelemetry| Store[("Logs in OneUptime")]
    Store --> Count["Overeenkomende logs tellen<br/>in het tijdvenster"]
    Count --> Check{"Criteria vervuld?"}
    Check -->|"Eerste overeenkomst"| Act["Status wijzigen,<br/>waarschuwing of incident"]
    Check -->|Geen| Default["Standaardstatus"]
```

Elke minuut telt OneUptime de logs die aan de filters van de monitor voldoen en binnen het tijdvenster zijn geschreven. Dat aantal vergelijkt het van boven naar beneden met de criteria van de monitor, en het eerste criterium dat overeenkomt, bepaalt wat er gebeurt. Komt er geen overeen, dan gaat de monitor terug naar zijn standaardstatus.

## Voordat u begint

- Uw services sturen logs naar OneUptime via OpenTelemetry (of een andere logbron die OneUptime opneemt). Zie [OpenTelemetry](/docs/telemetry/open-telemetry).
- Om te filteren of te groeperen op een waarde in de logregel, zoals de naam van een tunnel of een gebruiker, maakt u er eerst een attribuut van met een [logboekpipeline](/docs/telemetry/log-pipelines).

## Een logs-monitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**. Of zoek in de logverkenner de logs waarover u geïnformeerd wilt worden en klik in de werkbalk op **Monitor maken** (de bel): de nieuwe monitor bewaakt vanaf het begin de zoekopdracht, de ernstniveaus, de services en de attributen van de verkenner. Het tabblad **Logboeken** van een service heeft dezelfde knop, en de monitor ervan bewaakt die service.

### Logs kiezen

Klik onder **Monitortype** op **Meer monitortypen** en kies **Logboeken** onder **Telemetrie**, of typ `logs` in het zoekvak. Vul een **Naam** in en klik dan op **Volgende**.

### Kiezen waarover de monitor u informeert

Kies onder **Waarover moet deze monitor je informeren?** voor **Te veel fouten**, **Er verschijnt een bericht** of **Logs blijven weg**. Elke keuze vult de te bewaken logs en de regel in, die u verderop kunt wijzigen. Kies **Iets anders** om ze zelf in te stellen.

### De te tellen logs kiezen

Stel in **Te bewaken logs** de velden **Logernst** en **Bericht bevat** in. Een filter dat u leeg laat, komt met elke log overeen. **Overeenkomende logs** onder de filters toont de logs waarmee ze nu overeenkomen.

### Verder verfijnen (optioneel)

Open **Meer velden** om te filteren op telemetrieservice, infrastructuurentiteit of attribuut. Wilt u één waarschuwing per tunnel, gebruiker of interface in plaats van één voor de hele monitor, voeg het attribuut dan toe onder **Groeperen op attributen** (zie [Waarschuwingen per groep](#waarschuwingen-per-groep-group-by)).

### Zeggen wanneer er gewaarschuwd wordt

Kies in **Wanneer waarschuwen** een **Voorwaarde**, het **Aantal logs** en een **Tijdvenster**. De zin eronder zegt de regel in gewone woorden terug. De grafiek daaronder telt de overeenkomende logs in elk venster van de afgelopen uren, tekent het getal van de regel als lijn en zegt hoe vaak de regel zou hebben gewaarschuwd. De knop ervan stelt een getal voor dat de regel in die tijd niet zou hebben overschreden.

### Kiezen wat er gebeurt

Kies in **Wat er gebeurt** voor **Een waarschuwing maken**, **Een incident melden** of **Beide**, en geef het een titel en een ernst. Zolang de regel overeenkomt, toont de monitor de status onder **Meer velden**; komt hij niet meer overeen, dan gaat de monitor terug naar zijn standaardstatus en lost de waarschuwing of het incident zichzelf op.

### De monitor maken

Klik op **Monitor maken**. De monitor opent op zijn pagina **Overzicht**, en zijn eerste evaluatie volgt binnen een minuut.
:::

## Wat hij opvraagt

| Veld | Waarmee het overeenkomt | Standaard |
| --- | --- | --- |
| **Logernst** | Logs met een van de gekozen ernstniveaus. | Leeg: elk ernstniveau |
| **Bericht bevat** | Logs waarvan de body deze tekst bevat, zonder onderscheid tussen hoofd- en kleine letters. | Leeg: elke log |
| **Tijdvenster** (in **Wanneer waarschuwen**) | Logs van de laatste 5 seconden tot de laatste 24 uur. | **Laatste 5 minuten** |
| **Groeperen op attributen** | Geen filter: telt elke combinatie van waarden van deze attributen apart. | Leeg: één telling |
| **Opgelost door attributen** | Geen filter: de log die een groep oplost. Verschijnt zodra **Groeperen op attributen** een attribuut heeft; zie [Opgelost door een log](#opgelost-door-een-log). | Leeg: een groep wordt opgelost wanneer de logs ervan stoppen |
| **Filteren op service** (onder **Meer velden**) | Logs van een van de gekozen services. | Leeg: elke service |
| **Filteren op infrastructuurentiteit** (onder **Meer velden**) | Logs van een van de gekozen hosts, pods, containers en andere entiteiten. | Leeg: elke entiteit |
| **Filteren op attributen** (onder **Meer velden**) | Logs waarvan de attributen aan elke voorwaarde voldoen. Elke voorwaarde heeft een eigen operator, zoals "is gelijk aan" of "bevat". | Leeg: geen voorwaarde |

Alle filters die u instelt, moeten overeenkomen voordat een log wordt geteld.

### Ernst van logs

Elke log wordt opgeslagen met een van zeven ernstniveaus. Bij logs van OpenTelemetry komt die uit het ernstnummer van de log, dus kies op ernst en niet op de tekst die uw logger afdrukte:

| Ernst | Ernstnummers van OpenTelemetry |
| --- | --- |
| **Trace** | 1–4 |
| **Debug** | 5–8 |
| **Informatie** | 9–12 |
| **Waarschuwing** | 13–16 |
| **Fout** | 17–20 |
| **Fataal** | 21–24 |
| **Niet gespecificeerd** | Al het andere |

Een log zonder ernstnummer krijgt zijn ernst uit zijn ernsttekst, in hoofd- of kleine letters: `TRACE`, `DEBUG`, `INFO`, `WARN`, `ERROR` en `FATAL`, hun genummerde stappen zoals `WARN2`, en spellingen zoals `warning`, `notice`, `critical` en `emerg`. Elke andere tekst laat de ernst ongespecificeerd.

## Hoe hij wordt geëvalueerd

- **Elke minuut.** Een logs-monitor wordt niet door sondes gecontroleerd, dus hij heeft geen interval om in te stellen en geen pagina **Sondes en interval**.
- **Eén getal per evaluatie.** De monitor telt de logs die aan elk filter voldoen en binnen het **Tijdvenster** vóór de evaluatie zijn geschreven. Met **Laatste 5 minuten** kijkt elke evaluatie vijf minuten terug, dus de vensters van opeenvolgende evaluaties overlappen.
- **Geen logs is een aantal van 0.** Een service die geen logs meer schrijft, levert 0 op, en daar zoekt **Logs blijven weg** naar.
- **De onderbreking van OneUptime zelf is geen stilte.** Zolang het tijdvenster tijd bevat waarin OneUptime zelf geen gegevens ontving (het startte opnieuw, werd geüpgraded of werkte een achterstand weg), wacht de controle: de status verandert niet, en er wordt geen incident of waarschuwing geopend of opgelost. Zie [Als OneUptime geen gegevens ontvangt](/docs/monitor/when-oneuptime-is-not-receiving).
- **Criteria van boven naar beneden.** Het eerste criterium dat overeenkomt, beslist, dus zet het ernstigste bovenaan. Een gegroepeerde monitor werkt anders: hij controleert elk criterium voor elke groep (zie [De evaluatie van criteria verschilt](#de-evaluatie-van-criteria-verschilt)).

Elke statuswijziging wordt, met de reden ervan, vastgelegd op de **Statustijdlijn** van de monitor.

## Criteria

De criteria van een logs-monitor hebben één **Filtertype**: **Aantal logs**, het aantal logs dat in het venster overeenkwam. **Wanneer waarschuwen** stelt één criterium in, met als **Voorwaarde** **Meer dan**, **Minstens**, **Minder dan**, **Hoogstens**, **Precies**, **Ongewoon hoog**, **Ongewoon laag** of **Ongewoon hoog of laag**. Voor meerdere criteria, of één met meer dan één filter, klikt u op **Bewerken als eigen criteria** onder **Meer velden** in **Wat er gebeurt**: elk criterium daar heeft een **Filtervoorwaarde** en, bij een drempelvoorwaarde, een **Waarde**.

| Filtervoorwaarde | Komt overeen wanneer het aantal logs… |
| --- | --- |
| **Groter dan** | boven de waarde ligt |
| **Groter dan of gelijk aan** | gelijk is aan de waarde of hoger |
| **Kleiner dan** | onder de waarde ligt |
| **Kleiner dan of gelijk aan** | gelijk is aan de waarde of lager |
| **Gelijk aan** | precies de waarde is |
| **Afwijkend hoog** | boven het verwachte bereik voor dit uur van de week ligt |
| **Afwijkend laag** | onder dat bereik ligt |
| **Afwijkend** | buiten dat bereik ligt, in welke richting ook |

De anomaliecondities hebben geen **Waarde**. Kies een **Gevoeligheid** (Laag, Gemiddeld, de standaard, of Hoog) en, in de eigen criteria, een **Baseline-venster** van 14 (de standaard), 28, 60 of 90 dagen. OneUptime zet het aantal om in een tempo per minuut en vergelijkt dat met vensters van dezelfde lengte rond hetzelfde tijdstip in eerdere weken, zo ver als het **Baseline-venster** teruggaat; wat er nu gebeurt, hoort nooit bij die vergelijking. De baseline telt met alle filters van de monitor, ook met de tekst- en attribuutfilters. Een monitor met een daarvan heeft de opgeslagen logs van meer dan twee weken nodig: waar die korter worden bewaard, blijft het criterium leren en gaat het nooit af. Minuten zonder logs tellen ook mee, dus een service die vaak stil is, telt niet als ongewoon laag omdat hij stil is. Een venster telt alleen als ongewoon hoog ten opzichte van de vensters met logs, en alleen met minstens 20, 10 of 5 logs bij de gevoeligheid Laag, Gemiddeld of Hoog, zodat noch de gebruikelijke piek van een taak noch de eerste paar regels van een stille service het laten afgaan. Zolang de services van de monitor geen twee weken geschiedenis hebben, is het criterium nog aan het leren en gaat het niet af.

Een logs-monitor die in Monitor maken is aangemaakt, begint met de regel van wat u onder **Waarover moet deze monitor je informeren?** hebt gekozen:

| Keuze | Regel | Wat er gebeurt |
| --- | --- | --- |
| **Te veel fouten** | **Logernst** **Fout** en **Fataal**, **Meer dan** `10` in **Laatste 5 minuten** | Maakt een waarschuwing, die zichzelf oplost |
| **Er verschijnt een bericht** | **Meer dan** `0` in **Laatste 5 minuten** | Maakt een waarschuwing, die zichzelf oplost |
| **Logs blijven weg** | **Precies** `0` in **Laatste 10 minuten** | Meldt een incident, dat zichzelf oplost |

Een logs-monitor die via de API of Terraform is aangemaakt, heeft alleen de criteria die u hem geeft. Zonder criteria wordt hij nooit beoordeeld en blijft hij in de status waarin hij begon. Deze twee zijn een begin:

| Criterium | Filter | Effect |
| --- | --- | --- |
| Controleer of … offline is | **Aantal logs** **Gelijk aan** `0` | Zet de monitor offline en meldt een incident, dat automatisch wordt opgelost |
| Controleer of … online is | **Aantal logs** **Groter dan** `0` | Zet de monitor online |

## Uitgewerkt voorbeeld: een piek in fouten

U wilt een incident wanneer de checkout-service in vijf minuten meer dan 50 fouten logt:

- **Logernst**: **Fout**
- **Tijdvenster**: **Laatste 5 minuten**
- **Filteren op service**: `checkout`
- **Wanneer waarschuwen**: **Meer dan** `50`
- **Wat er gebeurt**: **Een incident melden**

Vier opeenvolgende evaluaties:

| Tijd | Foutlogs in de laatste 5 minuten | Komt de regel overeen? | Wat er gebeurt |
| --- | --- | --- | --- |
| 10:00 | 12 | Nee | De monitor is online. |
| 10:01 | 64 | Ja | De monitor gaat offline en er wordt een incident gemeld. |
| 10:02 | 81 | Ja | Blijft offline. Het incident is al open, dus er wordt geen tweede gemeld. |
| 10:06 | 9 | Nee | De monitor is weer online, en het incident lost zichzelf op omdat **Incident automatisch oplossen** aan staat. |

Omdat de vensters overlappen, houdt één uitbarsting van fouten het aantal tot vijf minuten na afloop hoog. Gebruik een korter venster voor een monitor die sneller moet herstellen.

## Waarschuwingen per groep (Group By)

**Groeperen op attributen** splitst de telling van een logs-monitor op in één telling per afzonderlijke combinatie van attribuutwaarden (één per IPsec-tunnel, per VPN-gebruiker, per firewall-interface) en evalueert de criteria voor elke groep apart. Het is de tegenhanger voor logs van de [Group By](/docs/monitor/metrics-monitor#waarschuwingen-per-reeks-group-by) van een metrics-monitor.

### Eén waarschuwing per groep

Zonder Group By is een monitor die op beëindigde IPsec-tunnels let één enkele telling voor de hele monitor, en geeft hij **één waarschuwing voor de hele monitor**. Zolang die waarschuwing open is, levert het uitvallen van een tweede tunnel niets nieuws op: de monitor waarschuwt al.

Met Group By op de tunnelnaam opent de beëindiging van tunnel `HQ-Branch1` een eigen waarschuwing, en opent de beëindiging van tunnel `Branch2` tien minuten later een **tweede, afzonderlijke waarschuwing** ernaast.

```mermaid title="Zonder en met Group By"
flowchart TB
    subgraph Without["Zonder Group By"]
        direction TB
        A1["HQ-Branch1 valt uit"] --> M1["Eén telling"]
        B1["Branch2 valt uit"] --> M1
        M1 --> X1["Eén waarschuwing"]
    end
    subgraph With["Gegroepeerd op con_name"]
        direction TB
        A2["HQ-Branch1 valt uit"] --> X2["Waarschuwing<br/>voor HQ-Branch1"]
        B2["Branch2 valt uit"] --> Y2["Waarschuwing voor Branch2"]
    end
    Without ~~~ With
```

### Onafhankelijk oplossen

De waarschuwing of het incident van elke groep wordt los van de andere opgelost. Zodra een groep niet meer aan de criteria voldoet (`HQ-Branch1` logt binnen het tijdvenster geen beëindigingen meer), wordt de waarschuwing ervan opgelost, terwijl die van `Branch2` open blijft tot ook `Branch2` stopt. Het herstel van de ene groep sluit nooit de waarschuwing van een andere.

Een logs-monitor ziet gebeurtenissen, geen toestanden: de waarschuwing van een groep wordt opgelost zodra die groep een volledig tijdvenster lang niets heeft gelogd dat aan de criteria voldoet, of de tunnel nu weer werkt of niet, tenzij de monitor de log noemt die zegt dat hij weer werkt, zoals hieronder.

### Opgelost door een log

Een apparaat dat een tunnel als uitgevallen meldt, meldt meestal ook dat hij weer werkt. **Opgelost door attributen** noemt die log: is het ingesteld, dan blijft de waarschuwing of het incident van een groep open tot er voor dezelfde groep een log met die attributen binnenkomt, in plaats van opgelost te worden wanneer de logs van de groep stoppen.

Neem een monitor die logs met `event.name` = `vpn.tunnel_down` telt, gegroepeerd op `event.device` en `vpn.tunnel.name`, met **Opgelost door attributen** ingesteld op `event.name` = `vpn.tunnel_up`. Valt tunnel `HQ-Branch1` uit, dan opent dat de waarschuwing ervan. De waarschuwing blijft de hele nacht open, ook al logt de firewall niets meer over de tunnel, en wordt opgelost wanneer de firewall meldt dat `HQ-Branch1` weer werkt. Valt de tunnel opnieuw weg, dan opent dat een nieuwe waarschuwing.

- Het veld verschijnt zodra **Groeperen op attributen** een attribuut heeft. Het neemt tot 10 attributen aan, en een oplossende log draagt ze allemaal.
- Een oplossende log hoort bij een groep als hij voor de group-by-attributen de waarden van de groep heeft, dus beide soorten logs moeten die attributen dragen.
- De telemetrieservices en het tijdvenster van de monitor gelden ook voor oplossende logs. De tekst- en ernstfilters niet: die beschrijven het probleem.
- Een groep waarvan de nieuwste log een oplossende is, wordt gesloten. Een groep die het probleem daarna opnieuw logde, blijft open.
- U kunt een waarschuwing nog steeds zelf oplossen.

[Netwerkgebeurtenissen](/docs/monitor/network-events) maakt deze monitoren voor u, één klik per waarschuwing.

### Voorbeeld: één waarschuwing per Sophos-IPsec-tunnel

Hierbij wordt ervan uitgegaan dat de syslog-regels van de firewall in attributen worden gesplitst met een [Key=Value-parser](/docs/telemetry/log-pipelines#keyvalue-parser), zonder doelprefix, zodat de tunnelnaam het attribuut `con_name` is:

```text
log_component="IPSec" con_name="HQ-Branch1" status="Terminated" message="IPSec Connection HQ-Branch1 between 10.171.4.117 and 10.171.4.118 for Child HQ-Branch1 terminated."
```

:::steps
1. Maak een monitor van het type **Logboeken** en kies **Er verschijnt een bericht**.
2. Zet **Bericht bevat** op `terminated` en het **Tijdvenster** op **Laatste 5 minuten**.
3. Voeg onder **Meer velden** het attribuutfilter `log_component` = `IPSec` toe.
4. Voeg onder **Groeperen op attributen** `con_name` toe.
5. Laat de regel op **Meer dan** `0` staan, en geef de waarschuwing of het incident de titel `IPsec tunnel {{con_name}} terminated`.
:::

Elke tunnel die een beëindiging logt, krijgt nu een eigen waarschuwing (`IPsec tunnel HQ-Branch1 terminated`, `IPsec tunnel Branch2 terminated`), en elke waarschuwing wordt los van de andere opgelost.

### Groepswaarden in titels en beschrijvingen

De waarde van elk Group By-attribuut is een [templatevariabele](/docs/monitor/incident-alert-templating) in de titel, de beschrijving en de herstelnotities van de waarschuwing of het incident, net als de labels van een metriekreeks: groeperen op `con_name` geeft u `{{con_name}}`. Een sleutel met punten wordt als pad gelezen, dus `sophos.con_name` wordt `{{sophos.con_name}}`. Wanneer de titel de groep nog niet noemt, wordt de groep eraan toegevoegd (`IPsec tunnel terminated - Con Name: HQ-Branch1`), en `{{seriesResourceSuffix}}` en `{{seriesResourceSummary}}` werken zoals bij metrics-monitoren.

### Hoe groepen worden geteld

- Tot 10 attributen. Elke afzonderlijke combinatie van hun waarden is een groep.
- Een log zonder een Group By-attribuut wordt voor dat attribuut geteld met een **lege waarde**, dus logs zonder het attribuut vormen een eigen groep, waarvan de waarschuwing er geen waarde voor noemt. Komen alle waarschuwingen binnen zonder groepswaarde, controleer dan de sleutel van het attribuut: een logboekpipeline met een doelprefix slaat `con_name` op als `sophos.con_name`.
- Groepswaarden van meer dan 256 tekens worden ingekort tot 256.
- **Elke groep wordt bij elke controle geëvalueerd**, tot 10.000 groepen. Komen er meer overeen, dan neemt de controle eerst de groepen met een open waarschuwing of incident en daarna die met de meeste logs. Voor de overige gaat bij die controle niets open of dicht, en het logboek van de monitor meldt hoeveel het er zijn. Maak dan de filters van de monitor nauwer, of groepeer op attributen met minder waarden.

### De evaluatie van criteria verschilt

- **Elk criterium wordt geëvalueerd**, net als bij een gegroepeerde metrics-monitor, dus verschillende groepen kunnen tegelijk aan verschillende criteria voldoen. Elk criterium leest het aantal logs van de groep, dus twee criteria waaraan één groep voldoet, zijn niveaus van één controle: de groep krijgt nog steeds één waarschuwing, van het eerste; zet de criteria dus op volgorde van ernstigst naar minst ernstig.
- **Een groep bestaat alleen als hij in het tijdvenster iets heeft gelogd.** Criteria als **Gelijk aan 0** en **Kleiner dan** gaan daarom alleen af voor groepen die minstens één keer hebben gelogd; om gewaarschuwd te worden wanneer logs helemaal niet meer binnenkomen, gebruikt u een monitor zonder Group By.
- **Anomaliedetectie** (**Afwijkend hoog**, **Afwijkend laag**, **Afwijkend**) wordt niet per groep geëvalueerd (de baseline omvat de hele monitor), dus die filters komen bij een gegroepeerde monitor nooit overeen.
- De status van de monitor volgt het eerste criterium waaraan een groep voldoet onder de criteria die de status wijzigen: een criterium dat alleen waarschuwt, zet er geen. Een criterium dat de monitor alleen terugbrengt naar zijn standaardstatus en geen waarschuwing of incident opent, wacht op de groepen die voldeden aan een criterium dat een andere status zet, tot elk van hen eraan voldoet of in het tijdvenster niets logt. Voldoet geen enkele groep aan een criterium dat de status wijzigt en wordt op geen enkele gewacht, dan gaat de monitor terug naar zijn standaardstatus.

## Problemen oplossen

:::details De monitor is offline, maar mijn service schrijft wel logs
Het aantal was 0, dus de filters komen met geen enkele log van de service overeen. Open de pagina **Criteria** van de monitor (onder **Configuratie**) en klik op **Criteria bewerken**: **Overeenkomende logs** toont wat de filters nu selecteren, en de grafiek in **Wanneer waarschuwen** telt ze in elk venster. De gebruikelijke oorzaken zijn een ernst gekozen op de tekst die de logger afdrukt in plaats van op het ernstnummer (zie [Ernst van logs](#ernst-van-logs)), een service- of attribuutfilter dat niet overeenkomt, en een tijdvenster dat korter is dan de tussenpoos tussen de logs van de service.
:::

:::details Er was een piek, maar er kwam geen waarschuwing
De criteria worden van boven naar beneden gecontroleerd en de eerste overeenkomst beslist. Een breed criterium boven het criterium dat u verwachtte, zoals **Aantal logs** **Groter dan** `0`, komt eerst overeen en houdt de rest tegen. Zet het ernstigste criterium bovenaan.
:::

:::details Een anomaliecriterium gaat nooit af
Het is nog aan het leren: de services van de monitor hebben nog geen twee weken geschiedenis, of de monitor filtert op tekst of attribuut en zijn logs worden niet langer dan twee weken bewaard. Bij een monitor met **Groeperen op attributen** komen anomaliecondities nooit overeen; gebruik daar een drempel.
:::

:::details Groepswaarschuwingen komen binnen zonder groepswaarde
Logs zonder het Group By-attribuut worden geteld met een lege waarde. Controleer de exacte naam van de sleutel in de logverkenner: een logboekpipeline met een doelprefix slaat `con_name` op als `sophos.con_name`.
:::

## Volgende stappen

:::cards
- [Logboekpipelines](/docs/telemetry/log-pipelines): Splits logregels in attributen om op te filteren en te groeperen.
- [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating): Zet groepswaarden en aantallen in titels en beschrijvingen.
- [Metrics-monitor](/docs/monitor/metrics-monitor): Word gewaarschuwd op een metriek, per host of per container.
- [Traces-monitor](/docs/monitor/traces-monitor): Word op dezelfde manier gewaarschuwd voor mislukte spans.
:::
