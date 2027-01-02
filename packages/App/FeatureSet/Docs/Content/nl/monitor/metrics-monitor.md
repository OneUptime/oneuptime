# Metrics-monitor

Een metrics-monitor vraagt de metrieken op die uw applicaties en infrastructuur naar OneUptime sturen, combineert ze met formules wanneer u een verhouding of een totaal nodig hebt, en vergelijkt het resultaat over een voortschrijdend tijdsbereik met uw criteria. Gebruik hem voor aantallen verzoeken, foutverhoudingen, wachtrijdieptes, CPU, geheugen en schijf (elke numerieke reeks), met één waarschuwing per host of per container wanneer u hem groepeert.

:::cards
- [De monitor maken](#een-metrics-monitor-maken): Query's, formules, een tijdsbereik en criteria.
- [Hoe hij wordt geëvalueerd](#hoe-hij-wordt-geëvalueerd): Datapunten, formules en de aggregatie van de criteria.
- [Uitgewerkt voorbeeld](#uitgewerkt-voorbeeld-een-groeiende-wachtrij): Dezelfde gegevens onder elke aggregatie.
- [Waarschuwingen per reeks](#waarschuwingen-per-reeks-group-by): Eén waarschuwing per host, container of koppelpunt.
:::

## Hoe het werkt

```mermaid title="Van metriekquery's naar een status, elke minuut"
flowchart TB
    Src["Applicaties en hosts"] -->|OpenTelemetry| Store[("Metrieken in OneUptime")]
    Store --> Query["Query's a, b<br/>één datapunt per interval"]
    Query --> Formula["Formules, zoals a / b * 100"]
    Formula --> Reduce["Aggregatie van het criterium<br/>Gemiddelde, Maximum, Any Value"]
    Reduce --> Check{"Voorwaarde vervuld?"}
    Check -->|Ja| Act["Status wijzigen,<br/>waarschuwing of incident"]
```

Elke minuut voert OneUptime elke metriekquery van de monitor uit over het tijdsbereik ervan. Een query levert één datapunt per tijdsinterval op, en formules combineren de query's interval voor interval. Elk criterium brengt vervolgens de datapunten van de query of formule die het controleert terug tot één uitkomst (hun gemiddelde, hun maximum of een test van elk punt) en vergelijkt die met zijn drempel.

## Voordat u begint

- Uw applicaties of infrastructuur sturen metrieken naar OneUptime via OpenTelemetry. Zie [OpenTelemetry](/docs/telemetry/open-telemetry).
- Ken de naam van de metriek en de attributen waarop u wilt filteren of groeperen. De lijsten **Metriek** en **Groeperen op** bieden alleen namen en attributen die OneUptime al heeft ontvangen.

## Een metrics-monitor maken

:::steps
### Een nieuwe monitor beginnen

Ga naar **Monitoren** en klik op **Monitor maken**. Of bouw in de metriekverkenner de grafiek op die u wilt bewaken en klik op **Monitor maken vanuit deze weergave**: de nieuwe monitor begint met de query's ervan.

### Metrics kiezen

Klik onder **Monitortype** op **Meer monitortypen** en kies **Metrieken** onder **Telemetrie**, of typ `metrics` in het zoekvak. Vul een **Naam** in en klik dan op **Volgende**.

### De metriekquery's toevoegen

Kies in **Te bewaken metriek** een **Metriek** en hoe u die aggregeert met **Aggregeren op**. Open **Filters en groepering** om op attributen te filteren of om te groeperen met **Groeperen op**. Klik op **Metriek toevoegen** voor nog een query, of op **Formule toevoegen** om ze te combineren. De grafiek onder de query's toont de afgelopen uren, met de waarde van de regel als rode lijn, zodat u de waarden ziet die de regel gaat controleren.

### Zeggen wanneer er gewaarschuwd wordt

Kies in **Wanneer waarschuwen** bij **Gemeten als** hoe de metriek wordt gemeten, en daarna een **Tijdvenster**, een **Voorwaarde** en een **Waarde**. Heeft de stap meer dan één query of formule, kies dan ook de **Metriek** die de regel leest. De zin eronder zegt de regel in gewone woorden terug.

### Kiezen wat er gebeurt

Kies in **Wat er gebeurt** voor **Een waarschuwing maken**, **Een incident melden** of **Beide**, en geef het een titel en een ernst. Zolang de regel overeenkomt, toont de monitor de status onder **Meer velden**; komt hij niet meer overeen, dan gaat de monitor terug naar zijn standaardstatus en lost de waarschuwing of het incident zichzelf op.

### De monitor maken

Klik op **Monitor maken**. De monitor opent op zijn pagina **Overzicht**, en zijn eerste evaluatie volgt binnen een minuut. De kaart boven aan de pagina toont wat de monitor controleert, zoals hij het leest, over de afgelopen drie uur: de waarde van elk criterium is een lijn over de query of formule die het vergelijkt, de kant die waarschuwt is gearceerd, en de statuswijzigingen van de monitor en de incidenten en waarschuwingen die hij opent zijn op de tijdlijn gemarkeerd, zodat u ziet hoe dicht de metriek bij een waarschuwing is. Kies een andere periode, sleep over een grafiek om in te zoomen, of wijzig en voeg daar metrieken toe; een waarde op een som of een aantal wordt getekend op periodes waarvan de punten een minuut lang zijn, zoals de monitor ze telt.
:::

## Wat hij opvraagt

### Metriekquery's

| Veld | Wat het doet | Standaard |
| --- | --- | --- |
| **Metriek** | De metriek die wordt opgevraagd. | Verplicht |
| **Aggregeren op** | Hoe de waarden in elk tijdsinterval tot één datapunt worden gecombineerd: Gem., Som, Min, Max, Aantal, of een percentiel (P50, P75, P90, P95 of P99). | Gem. |
| **Filteren op attributen** (onder **Filters en groepering**) | Alleen reeksen waarvan de attributen aan deze voorwaarden voldoen. | Geen filter |
| **Groeperen op** (onder **Filters en groepering**) | Eén reeks per unieke waarde van deze attributen (zie [Waarschuwingen per reeks](#waarschuwingen-per-reeks-group-by)). | Eén reeks |

Elke query en formule krijgt een variabele (`a`, `b`, `c` enzovoort), in de volgorde waarin u ze toevoegt. Een criterium noemt de query of formule die het vergelijkt bij deze variabele, en wordt niet opgeslagen als de monitor er geen met die naam heeft. Een monitor die is opgeslagen voordat OneUptime dit controleerde, kan nog zo'n criterium hebben: het wordt in plaats daarvan beoordeeld met de eerste query, en de pagina van de monitor en het logboek van de controles zeggen dat totdat u een andere kiest.

### Formules

Een formule combineert queryvariabelen met `+`, `-`, `*`, `/`, `%`, `^` en haakjes, interval voor interval. U kunt de variabelen met of zonder een `$` ervoor schrijven:

- `a / b * 100`: het aandeel van `b` dat `a` is, als percentage
- `a + b`: twee metrieken bij elkaar opgeteld
- `a - b`: het verschil ertussen

### Voortschrijdend tijdvenster

Het **Tijdvenster** in **Wanneer waarschuwen** bepaalt hoe ver elke evaluatie terugkijkt: **Laatste 1 minuut**, **Laatste 5 minuten**, **Laatste 10 minuten**, **Laatste 15 minuten**, **Laatste 30 minuten**, **Laatste 1 uur**, **Laatste 2 uur**, **Laatste 3 uur**, **Laatste 6 uur**, **Laatste 12 uur**, **Laatste 24 uur**, **Laatste 2 dagen**, **Laatste 3 dagen**, **Laatste 7 dagen**, **Laatste 14 dagen**, **Laatste 30 dagen**, **Laatste 60 dagen**, **Laatste 90 dagen**, **Laatste 180 dagen** of **Laatste 365 dagen**.

Hoe langer het venster, hoe breder elk tijdsinterval, dus één datapunt staat voor meer tijd:

| Tijdvenster | Eén datapunt per |
| --- | --- |
| Laatste 1 minuut tot Laatste 3 uur | minuut |
| Laatste 6 uur, Laatste 12 uur | 5 minuten |
| Laatste 24 uur | 15 minuten |
| Laatste 2 dagen, Laatste 3 dagen | 30 minuten |
| Laatste 7 dagen | uur |
| Laatste 14 dagen, Laatste 30 dagen | dag |
| Laatste 60 dagen tot Laatste 180 dagen | week |
| Laatste 365 dagen | maand |

## Hoe hij wordt geëvalueerd

- **Elke minuut.** Een metrics-monitor wordt niet door sondes gecontroleerd, dus hij heeft geen interval om in te stellen en geen pagina **Sondes en interval**.
- **Eerst de query's, dan de formules.** Elke query levert één datapunt per tijdsinterval van het tijdsbereik op, volgens zijn **Aggregeren op**. Formules worden voor elk interval berekend uit de datapunten van de query's. Een query die telt wat er gebeurde, de som of het aantal van een teller of een histogram, telt 0 in een interval waarin hij geen datapunt heeft, zodra dat interval een minuut voorbij is, zodat een foutaandeel 0% is waar niets mislukte. Een meter, een gemiddelde of een percentiel zonder datapunt is onbekend, en de formule laat dat interval weg.
- **Dan de maat van de regel.** De regel brengt de datapunten van zijn metriek terug tot wat hij met zijn waarde vergelijkt, zoals **Gemeten als** zegt:

| Gemeten als | In de eigen criteria | De voorwaarde wordt getoetst aan… |
| --- | --- | --- |
| Het gemiddelde | Gemiddelde | het gemiddelde van de datapunten |
| De som | Som | de som van de datapunten |
| De hoogste waarde | Maximum Value | het hoogste datapunt |
| De laagste waarde | Minimum Value | het laagste datapunt |
| Elke waarde (het hele venster) | All Values | elk datapunt: ze moeten allemaal aan de voorwaarde voldoen en het hele tijdsbereik dekken |
| Een willekeurige waarde (op enig moment) | Any Value | elk datapunt: het is genoeg als er één aan de voorwaarde voldoet |

- **Criteria van boven naar beneden.** Bij een monitor zonder Group By beslist het eerste criterium dat overeenkomt, dus zet het ernstigste bovenaan. Een gegroepeerde monitor controleert elk criterium voor elke reeks (zie [De evaluatie van criteria verschilt](#de-evaluatie-van-criteria-verschilt)).
- **Geen gegevens is niet nul.** Wanneer de query in het tijdsbereik geen datapunten oplevert, doet de regel wat **Als er geen gegevens zijn** zegt, onder **Meer velden** in **Wanneer waarschuwen**: **Niets** (de standaard: de regel komt niet overeen), **Als nul tellen** of **Waarschuwen, alsof ze overeenkwam**. Het gemiddelde en de percentielen van een histogram hebben geen datapunt zolang er niets wordt gemeten: een service zonder verzoeken heeft geen responstijd.
- **Een reeks die eindigt, geldt als geen gegevens.** Als de Prometheus-receiver van een collector een reeks niet meer kan lezen, omdat de scrape mislukte of de reeks verdwenen is, stuurt hij een staleness-markering: een datapunt zonder waarde. Daar eindigt de reeks. Een markering is nooit een waarde van 0: een interval met alleen markeringen heeft geen datapunt, en een markering naast echte waarden verandert geen van die waarden. Een mislukte scrape laat dus nooit een regel afgaan die onder een drempel waarschuwt, en een regel die bij stilte waarschuwt, gaat af zodra het tijdsbereik niets anders dan markeringen meer bevat.
- **Elke waarde heeft het hele tijdsbereik nodig.** Een reeks voldoet pas aan een regel gemeten als **Elke waarde (het hele venster)** als haar datapunten het tijdsbereik dekken, van het begin tot nu, zonder een gat van meer dan één ontbrekend datapunt. Gegevens die te laat blijven binnenkomen (die van CloudWatch, of van een collector waarvan de klok achterloopt) tellen zo ver als ze reiken, en de waarschuwing of het incident laat zien hoe laat ze binnenkomen. Een host, container of deployment die net gegevens begint te sturen, of die een tijd stil was, wacht tot er gegevens voor een heel tijdsbereik zijn, en het evaluatielogboek laat zien hoe ver het is: `Waiting for 15 minutes of data: 2 of 15 minutes so far`. Een reeks waarvan de waarschuwing of het incident al open is, wordt alleen op haar datapunten beoordeeld, zodat een kort gat in haar gegevens het niet oplost. Stuurt de metriek minder vaak gegevens dan het tijdsbereik lang is, dan telt één los datapunt voor het hele bereik zodra het een paar minuten oud is; wilt u beoordelen hoe lang een waarde aanhoudt, maak het tijdsbereik dan minstens twee meldintervallen lang.
- **De onderbreking van OneUptime zelf is geen stilte.** Zolang het tijdsbereik tijd bevat waarin OneUptime zelf geen gegevens ontving (het startte opnieuw, werd geüpgraded of werkte een achterstand weg), wacht de controle: de status verandert niet, en er wordt geen incident of waarschuwing geopend of opgelost, wat **Als er geen gegevens zijn** ook zegt. Zie [Als OneUptime geen gegevens ontvangt](/docs/monitor/when-oneuptime-is-not-receiving).
- **Een controle heeft limieten.** Een monitor kan tot 50 query's en 50 formules hebben, een query tot 50 filters op attributen, en een filter kan zoeken naar een tekst van hoogstens 2.000 tekens. De query's van één controle hebben samen vierenhalve minuut, en wat ze vinden mag tot 384 MB geheugen innemen: in de regel genoeg voor twee query's van elk 100.000 datapunten met een formule van beide. Een monitor die een van deze limieten overschrijdt, wordt niet beoordeeld: hij opent en lost niets op, en zijn logboeken zeggen welke limiet het is. Duurt dat een uur, dan krijgen de eigenaren van de monitor één keer bericht. Filter dan de query's, groepeer op minder attributen of verdeel ze over meer monitoren. Op een server die u zelf host, geeft `TELEMETRY_MONITOR_EVALUATION_MAX_MEGABYTES_PER_CHECK` in de [instellingen](/docs/self-hosted/settings-reference) een controle meer geheugen.

## Criteria

Deze monitoren evalueren altijd de **Metriekwaarde**: de geaggregeerde waarde van de ingestelde metriekquery of formule. **Wanneer waarschuwen** stelt één criterium in uit **Gemeten als**, **Tijdvenster**, **Voorwaarde** en **Waarde**. Heeft de metriek een eenheid, kies dan de eenheid van de waarde ernaast. De **Voorwaarde** is **Boven**, **Op of boven**, **Onder**, **Op of onder**, **Precies**, **Alles behalve**, **Ongewoon hoog**, **Ongewoon laag**, **Ongewoon hoog of laag**, **Verwacht boven** of **Verwacht onder**. Voor meerdere criteria, zoals ernstbanden, klikt u op **Bewerken als eigen criteria** onder **Meer velden** in **Wat er gebeurt**: elk criterium daar heeft een **Metriek**, een **Aggregatie**, een **Voorwaarde** en een **Drempel**.

| Voorwaarde | Komt overeen wanneer de waarde… |
| --- | --- |
| **Groter dan** | boven de drempel ligt |
| **Groter dan of gelijk aan** | gelijk is aan de drempel of hoger |
| **Kleiner dan** | onder de drempel ligt |
| **Kleiner dan of gelijk aan** | gelijk is aan de drempel of lager |
| **Gelijk aan** | precies de drempel is |
| **Niet gelijk aan** | iets anders dan de drempel is |
| **Afwijkend hoog** | boven het verwachte bereik voor dit uur van de week ligt |
| **Afwijkend laag** | onder dat bereik ligt |
| **Afwijkend** | buiten dat bereik ligt, in welke richting ook |
| **Verwacht boven** | op weg is boven de drempel uit: de trend ligt er aan het eind van **Termijn** boven |
| **Verwacht onder** | op weg is onder de drempel, aan het eind van **Termijn** |
| **Geen gegevens** | ontbreekt: de query stuurde niets in het venster |
| **Gegevens aanwezig** | aanwezig is: de query stuurde iets in het venster |

De anomaliecondities hebben geen drempel. **Wanneer waarschuwen** toont in plaats daarvan **Gevoeligheid** (Laag, Gemiddeld, de standaard, of Hoog), en de eigen criteria ook een **Baseline-venster** (14 dagen, de standaard, 28, 60 of 90), en elk datapunt wordt vergeleken met hetzelfde uur van de week op eerdere dagen, zo ver als dat venster teruggaat. Wat er nu gebeurt, hoort nooit bij die vergelijking, dus een verandering die aanhoudt blijft waarschuwen totdat ze een week later in die eerdere dagen is opgenomen. Zolang dat uur van de week geen twee weken geschiedenis heeft, is het criterium nog aan het leren en levert het geen waarschuwingen op.

De voorspellingsvoorwaarden vergelijken waar de metriek naartoe gaat met de drempel, zodat een schijf die elke dag een beetje voller wordt al dagen voordat hij vol is waarschuwt. Elke controle trekt een rechte lijn door de datapunten van elke reeks in het **Tijdvenster** en trekt die zo ver door als **Termijn** aangeeft, van 1 uur tot 30 dagen: een week, tenzij je het wijzigt. Het criterium komt overeen wanneer die lijn aan het eind van die tijd voorbij de drempel is, en het incident zegt waar de metriek naartoe gaat en wanneer hij de drempel passeert. Kies een lang venster, zoals **Laatste 7 dagen**, zodat de lijn volgt hoe de metriek groeit en niet de dagelijkse schommelingen. Een reeks wordt voorspeld zodra de gegevens de helft van het venster beslaan, en niet meer zodra er geen gegevens meer komen. Om gewaarschuwd te worden voordat een bestandssysteem volloopt, volg je `system.filesystem.utilization` met Max, gegroepeerd per host en mountpoint, en waarschuw je wanneer het naar verwachting binnen 7 dagen boven 90% uitkomt.

Waarmee een datapunt wordt vergeleken, hangt af van de query:

- **Zijn services.** Een monitor die services noemt, wordt alleen met die services vergeleken. Een monitor die er geen noemt, wordt vergeleken met elke service die de metric rapporteert.
- **Een gemiddelde, minimum, maximum of percentiel van een gewone metric** wordt vergeleken met de samples van de metric, zo ver als het **Baseline-venster** teruggaat.
- **Een som of een telling, en elke query op een histogram,** wordt vergeleken met de eigen datapunten van de query, net als een percentiel van de metric `_bucket` van een Prometheus-histogram. Die datapunten worden net zo lang bewaard als de metrics, dus de vergelijking gaat niet verder terug dan dat: 15 dagen, tenzij dat is gewijzigd.
- **Een query die op een attribuut is gefilterd of gegroepeerd** wordt vergeleken met zijn eigen datapunten, elke reeks met die van zichzelf, zodat een host wordt beoordeeld op wat die host doet. Die gaan zo ver terug als de metrics worden bewaard. Is dat minder dan twee weken, dan wordt een gemiddelde, minimum, maximum of percentiel in plaats daarvan vergeleken met alle reeksen van zijn services, wat alleen een verandering opmerkt die groot genoeg is om buiten het bereik van al die reeksen te vallen, en blijft een som, een telling of een query op een histogram leren. Een percentiel van een histogram, behalve dat van een `_bucket`-metric van Prometheus, blijft altijd leren. Een monitor die in meer dan 5.000 reeksen is verdeeld, wordt behandeld alsof de metrics minder dan twee weken worden bewaard.

Een som of een telling telt alleen als laag op een volledig datapunt met nog een volledig datapunt erna, omdat de nieuwste nog vollopen. Een venster van één minuut kan dus alleen een hoge waarde vinden.

Een metrics-monitor die in Monitor maken is aangemaakt, begint met één regel op zijn eerste query: **Het gemiddelde** over **Laatste 5 minuten**, **Boven** de **Waarde** die u invult, en **Een waarschuwing maken**.

Een nieuwe metrics-monitor die via de API of Terraform is aangemaakt, heeft alleen de criteria die u hem geeft. Zonder criteria wordt hij nooit beoordeeld en blijft hij in de status waarin hij begon. Deze twee op zijn eerste query zijn een begin, allebei met de aggregatie **Willekeurige waarde**:

| Criterium | Voorwaarde | Effect |
| --- | --- | --- |
| Controleer of … offline is | **Gelijk aan** `0` | Zet de monitor offline en meldt een incident, dat automatisch wordt opgelost |
| Controleer of … online is | **Groter dan** `0` | Zet de monitor online |

> [!NOTE]
> Het offline-criterium gaat af op een gerapporteerde waarde van 0, niet op stilte. Om gewaarschuwd te worden wanneer een metriek niet meer binnenkomt, zet u de **Als geen gegevens** ervan op **Trigger**.

## Uitgewerkt voorbeeld: een groeiende wachtrij

U wilt een incident wanneer de checkout-wachtrij diep blijft. Query `a` is de gauge `checkout.queue.depth`, met **Aggregeren op** Max, en het **Tijdvenster** is **Laatste 5 minuten**. Eén evaluatie ziet deze vijf datapunten van één minuut:

| Minuut | 10:01 | 10:02 | 10:03 | 10:04 | 10:05 |
| --- | --- | --- | --- | --- | --- |
| `a` | 640 | 980 | 1.500 | 1.620 | 1.100 |

Een regel **Boven** `1000` geeft voor elke keuze bij **Gemeten als** een ander antwoord:

| Gemeten als | Vergeleken met 1.000 | Overeenkomst? |
| --- | --- | --- |
| Het gemiddelde | 1.168 | Ja |
| De som | 5.840 | Ja |
| De hoogste waarde | 1.620 | Ja |
| De laagste waarde | 640 | Nee |
| Elke waarde (het hele venster) | 640, 980, 1.500, 1.620, 1.100 | Nee: twee punten liggen niet boven 1.000 |
| Een willekeurige waarde (op enig moment) | 640, 980, 1.500, 1.620, 1.100 | Ja: 1.500 wel |

**Het gemiddelde** waarschuwt bij een aanhoudende achterstand en negeert één diepe minuut; **Elke waarde (het hele venster)** wacht tot elke minuut in het bereik diep is; **Een willekeurige waarde (op enig moment)** waarschuwt bij de eerste diepe minuut.

## Waarschuwingen per reeks (Group By)

**Groeperen op** op een metriekquery splitst die query op in één reeks per unieke attribuutwaarde (één per host, één per container, één per koppelpunt), en een monitor met Group By evalueert elke reeks afzonderlijk. Die ene instelling is het verschil tussen "de vloot is ongezond" en "`prod-db-01` is ongezond".

### Eén waarschuwing per groep

Met Group By op `host.name` geeft een monitor voor schijfgebruik die vijftig hosts bewaakt **één waarschuwing (of incident) per host die de drempel overschrijdt**. Host A die volloopt, opent een eigen waarschuwing; host B die tien minuten later volloopt, opent er een tweede, afzonderlijke waarschuwing naast.

Zonder Group By is dezelfde monitor één scalair: de query voegt alle hosts samen tot één getal en de monitor geeft **één waarschuwing voor de hele monitor**. Zolang die waarschuwing open is, levert een tweede host die de drempel overschrijdt niets op (de monitor waarschuwt al, dus er is niets nieuws om te melden) en hoort de engineer van dienst nooit van host B. **Group By instellen is de manier om waarschuwingen per host te krijgen.** Wilt u per host, per container of per koppelpunt gewaarschuwd worden, stel het dan in.

### Onafhankelijk oplossen

Elke waarschuwing per groep volgt haar eigen groep. Wanneer host A weer onder de drempel zakt, wordt diens waarschuwing vanzelf opgelost, en de waarschuwing van host B blijft open tot host B herstelt. Het herstel van de ene groep sluit nooit de waarschuwing van een andere.

Een groep die niets stuurt, is niet hersteld. Noemen de labels een host, een cluster, een database of een andere bron die OneUptime in een lijst bijhoudt, en is er van die bron niets te horen terwijl andere wel rapporteren, dan blijft de waarschuwing open en houdt de monitor de status die hij door die groep heeft. De evaluatie in de logboeken van de monitor noemt de bron en sinds wanneer die stil is. De waarschuwing wordt opgelost zodra de bron weer rapporteert en in orde is, wordt gearchiveerd of 24 uur stil is geweest. Een groep die eindigt terwijl de bron nog rapporteert, zoals een verwijderde pod of een ontkoppelde schijf, wordt vanzelf opgelost. Staat **Als geen gegevens** op **Treat As Zero**, dan telt een stille groep als 0 en wordt de waarschuwing opgelost, tenzij ook 0 aan het criterium voldoet.

Een monitor die is gegroepeerd op host, cluster of een andere bron uit de lijsten, merkt het ook als er een niets meer stuurt, wanneer het criterium zegt wat ontbrekende gegevens betekenen. Hij verwacht gegevens van hoogstens 10.000 bronnen, de eerste op naam. Zijn er meer, dan kan een van de andere zonder waarschuwing stilvallen, en de evaluatie zegt dat.

### Veel groepen tegelijk

Een controle opent de waarschuwing van een criterium voor hoogstens 50 groepen, en het incident ervan voor hoogstens 50. Wanneer meer groepen tegelijk de drempel overschrijden, zoals wanneer een node met al zijn pods uitvalt, krijgen de eerste 50 hun eigen, en opent er voor de rest nog één waarschuwing (of incident): de titel zegt voor hoeveel groepen die staat, en de beschrijving noemt ze. Zolang die open is, openen die groepen niets van zichzelf, en die wordt opgelost zodra geen van hen de drempel nog overschrijdt. Een groep die later de drempel overschrijdt, krijgt zijn eigen, zoals elke groep.

### Elke reeks in het overzicht

Het **Overzicht** van de monitor toont in **Reeksen** elke reeks die de laatste controle las: de labels van de reeks, zoals de waarschuwingen ze noemen, de laatste waarde, de criteria waaraan de reeks voldoet en het open incident of de open waarschuwing. Een reeks die de status van de monitor vasthoudt, toont **Houdt de status vast**. Een monitor met veel reeksen toont er 50, eerst de reeksen die de status vasthouden of aan een criterium voldoen, en zegt hoeveel het er zijn.

### Wat elke waarschuwing bewaart

Elke waarschuwing of elk incident dat voor één groep wordt geopend, bewaart de controle die het opende alleen voor die groep: de reeks, de punten en de samenvatting van de evaluatie. Geen bewaarde controle is groter dan 256 KB, en de logboeken van een controle die moest worden ingekort om te passen, zeggen dat.

Waarschuwingen en incidenten die hiervoor werden geopend, bewaarden elke groep van de evaluatie, tot tientallen megabytes per stuk, op het record en opnieuw bij elk van zijn statuswijzigingen. Na de upgrade kort een taak die elk uur draait ze beetje bij beetje in, waarbij de eigen groep van elk record blijft, tot er geen meer over zijn.

> [!NOTE]
> Bij een zelfgehoste installatie hergebruikt PostgreSQL de ruimte die de ingekorte controles achterlaten, maar geeft die niet terug aan de schijf. Om de database te verkleinen zodra ze ingekort zijn, voert u in een onderhoudsvenster `VACUUM FULL` uit op de grootste tabellen, omdat dat elke tabel vergrendelt terwijl het die herschrijft, of gebruikt u `pg_repack`, dat dat niet doet.

### De evaluatie van criteria verschilt

- **Gegroepeerde monitoren evalueren elk criterium.** Ernstniveaus kunnen daardoor tegelijk bij verschillende groepen afgaan: met "Critical: groter dan 95" boven "Warning: groter dan 80" opent een host op 96% een kritieke waarschuwing terwijl een host op 85% bij dezelfde controle een gewone waarschuwing opent. Een host die beide niveaus overschrijdt, krijgt nog steeds precies één waarschuwing, van het eerste criterium dat overeenkomt, dus **zet de criteria op volgorde van ernstigst naar minst ernstig**. Niveaus zijn criteria op dezelfde metriek die alleen in hun drempels verschillen. Criteria op verschillende metrieken openen elk hun eigen waarschuwing: een host die bij één controle zowel zijn CPU-drempel als zijn geheugendrempel overschrijdt, krijgt twee waarschuwingen.
- **Niet-gegroepeerde monitoren stoppen bij het eerste criterium dat overeenkomt.** Alleen dat ene criterium gaat af, nog een reden om het waarschuwingscriterium boven het gezonde te zetten: een breed gezond criterium bovenaan komt bij bijna elke controle overeen en zorgt dat het waarschuwingscriterium eronder nooit wordt geëvalueerd.
- **De status van een gegroepeerde monitor komt terug met de reeksen die hem veranderden.** De monitor heeft één status, bepaald door het eerste criterium dat overeenkomt onder de criteria die de status wijzigen: een criterium dat alleen waarschuwt, zet er geen. Een criterium dat hem alleen terugbrengt naar zijn **Standaard monitorstatus** en geen waarschuwing of incident opent, wacht op de reeksen die voldeden aan een criterium dat een andere status zet, en komt overeen zodra elk van hen eraan voldoet: een host die nooit in de buurt van de drempel kwam, brengt de monitor niet terug. Tot dan behoudt de monitor zijn status, ook als geen criterium dat de status wijzigt overeenkomt, zodat een gezond criterium net onder de drempel voorkomt dat een reeks die eromheen schommelt de status steeds laat omslaan. De waarschuwing van elke reeks wordt nog steeds apart opgelost.

| Host | Schijf gebruikt | Critical (> 95) | Warning (> 80) | Gegeven waarschuwing |
| --- | --- | --- | --- | --- |
| `prod-db-01` | 96% | Ja | Ja | Critical |
| `prod-db-02` | 85% | Nee | Ja | Warning |
| `prod-db-03` | 40% | Nee | Nee | Geen |

### Een attribuut kiezen om op te groeperen

Groepeer op een attribuut dat echt iets afzonderlijks aanduidt waarvoor u iemand zou oproepen: het host-attribuut voor een hostmetriek van de hele vloot, het container- of pod-attribuut voor een containermetriek, het koppelpunt- of apparaat-attribuut voor een metriek van een bestandssysteem of van schijf-I/O, het interface-attribuut voor een netwerkmetriek. De keuzelijst **Groeperen op** wordt gevuld met de attributen die uw collector echt stuurt, dus kies uit de lijst in plaats van een sleutel met de hand te typen.

Groepeer geen metriek die al één scalair voor het hele systeem is (een leidersvlag voor het hele cluster, een achterstand van de scheduler, of de CPU van één host in een monitor voor één host). Zulke metrieken groeperen levert precies één reeks op en verandert niets behalve de titels van de waarschuwingen.

De waarden van het groeperingsattribuut zijn ook beschikbaar als [templatevariabelen](/docs/monitor/incident-alert-templating) in de titel, de beschrijving en de herstelnotities van de waarschuwing of het incident: groeperen op `host.name` laat de titel `Disk almost full on {{host.name}}` luiden.

## Waarschuwen bij een PromQL-expressie

Een stap kan een PromQL-expressie bewaken in plaats van metriekquery's: de querytaal van Prometheus, over de metrieken van uw project, zoals op de pagina [PromQL](/docs/telemetry/promql). Elke reeks die de expressie teruggeeft, wordt op zichzelf beoordeeld, zoals die van een gegroepeerde query: ze opent haar eigen waarschuwing of incident, dat wordt opgelost als die reeks herstelt of niet meer wordt teruggegeven.

:::steps
### Overschakelen naar PromQL

Klik in **Te bewaken metriek** op **PromQL**. **Querybouwer** brengt u terug naar de metriekquery's.

### De expressie schrijven

Typ haar, bijvoorbeeld `sum by (job) (rate(http_requests_total{status=~"5.."}[5m]))`, of begin bij **Een metriekenaam toevoegen**. De grafiek eronder tekent elke reeks over het tijdvenster en zegt wat er mis is met een expressie die niet draait, en [waarom een expressie niets vindt](/docs/telemetry/promql#wanneer-een-query-niets-vindt).

### De regel instellen

Kies in **Wanneer waarschuwen** bij **Gemeten als** hoe elke reeks wordt gemeten, en daarna een **Tijdvenster**, een **Voorwaarde** en een **Waarde**, zoals bij metriekquery's. De expressie wordt elke minuut van het venster geëvalueerd, dus **Elke waarde (het hele venster)** over **Laatste 5 minuten** vraagt dat een reeks vijf minuten lang overschrijdt, zoals `for: 5m` in een alertregel van Prometheus. Een venster van meer dan een uur wordt in plaats daarvan 30 tot 60 keer geëvalueerd, met gelijke tussenpozen, dat van een dag elke 24 minuten: wat tussen twee evaluaties gebeurt, wordt niet gezien.
:::

- **Een vergelijking in de expressie** houdt alleen de reeksen over waarvoor ze klopt: `rate(errors_total[5m]) > 0.1` geeft de reeksen boven 0.1 terug, en geen andere. Klik op **Verplaatsen naar Wanneer waarschuwen** om er de vergelijking van de regel van te maken: de grafiek toont dan elke reeks, en de regel beoordeelt ze elk. Zolang de vergelijking in de expressie staat, vraagt **Elke waarde (het hele venster)** dat ze elke minuut die wordt geëvalueerd klopt. Een minuut waarin ze niet klopt terwijl de gegevens er zijn, laat het wachten opnieuw beginnen en lost de waarschuwing op, zoals in Prometheus, en het logboek van de monitor noemt die minuut. Een minuut zonder gegevens doet geen van beide.
- **Elke reeks wordt bij elke controle beoordeeld.** Eén controle bewaart tot 60.000 datapunten, zoals die van 1.000 reeksen over een uur of van 12.000 over 5 minuten. Geeft de expressie er meer terug, dan bewaart de controle eerst de reeksen met een open waarschuwing of incident, daarna die aan een criterium voldoen. Alleen wanneer die er al te veel zijn, vallen er enkele af: voor hen gaat bij die controle niets open of dicht, en het logboek van de monitor meldt hoeveel het er zijn. Aggregeer de expressie dan met `sum by (...)`, voeg labelmatchers toe of maak het tijdvenster korter.
- **De limieten van elke PromQL-query gelden**, over de metrieken van de services die de monitor noemt, of van het hele project als hij er geen noemt.
- **Zijn grafieken tekenen de expressie.** De kaart boven aan de pagina **Overzicht** van de monitor tekent elke reeks die de expressie teruggeeft, en een incident of waarschuwing die hij opent, tekent de ene reeks die het opende, met de waarde van het criterium als lijn en de kant die alarmeert gearceerd. Ze lezen de expressie zoals u haar mag lezen, met dezelfde limieten als de pagina [PromQL](/docs/telemetry/promql).
- **Zijn statuswijzigingen verwijzen naar de logs en traces van de reeks.** **Oorzaak bekijken** in de **Statustijdlijn** van de monitor en de melding van de wijziging eindigen met links naar de logs en de traces van de reeks die de status zette. De links filteren op de attributen waar de labels van de reeks uit voortkomen, zoals logs en spans ze bewaren: `resource_host_name` is `resource.host.name`, en `job` is de naam van haar service. Een label dat niet uit precies één attribuut voortkomt, valt weg: een label dat de expressie maakte, zoals `label_replace` doet, een label dat alleen metrieken hebben, zoals `le` en `quantile`, en een label dat uit twee attributen met verschillende namen voortkwam. Elke link zegt waarop hij filtert en wat hij weglaat.
- **De anomalievoorwaarden worden niet aangeboden**: een expressie heeft geen eigen geschiedenis om zich mee te vergelijken. De voorspellingsvoorwaarden wel.

## Problemen oplossen

:::details De grafiek toont een overschrijding, maar de monitor waarschuwde niet
Controleer eerst **Gemeten als**: **Elke waarde (het hele venster)** komt alleen overeen wanneer elk datapunt in het tijdsbereik de waarde overschrijdt, en **Het gemiddelde** vlakt een korte piek af. **Elke waarde (het hele venster)** wacht ook tot een reeks gegevens voor het hele tijdsbereik heeft, dus een host of deployment die net gegevens begint te sturen, wordt nog niet beoordeeld. Controleer daarna of de regel de query of formule leest die u bedoelt (`a` is niet de formule `c`), en of de **Waarde** in de eenheid staat die u denkt.
:::

:::details De metriek kwam niet meer binnen en er gebeurde niets
Een tijdsbereik zonder datapunten is geen waarde van 0. Met **Als er geen gegevens zijn** op de standaardwaarde, **Niets**, komt de regel niet overeen. Zet het op **Waarschuwen, alsof ze overeenkwam** onder **Meer velden** in **Wanneer waarschuwen** om gewaarschuwd te worden bij stilte.
:::

:::details Ik krijg één waarschuwing voor de hele vloot
De query heeft geen **Groeperen op**, dus alle hosts worden samengevoegd tot één getal. Groepeer de query op het host-, container- of koppelpunt-attribuut (zie [Waarschuwingen per reeks](#waarschuwingen-per-reeks-group-by)).
:::

:::details Een anomaliecriterium gaat nooit af
Het is nog aan het leren: het uur van de week waarmee het vergelijkt, heeft nog geen twee weken geschiedenis. Een query die op een attribuut is gefilterd of gegroepeerd, leert van zijn eigen reeks, dus een nieuwe host of pod moet leren, hoe lang de metric ook al rapporteert. Een percentiel van een histogram, behalve dat van een `_bucket`-metric van Prometheus, blijft voorgoed leren, en dat geldt ook voor een som, een telling of een query op een histogram die op een attribuut is gefilterd of gegroepeerd als de metrics minder dan twee weken worden bewaard: er is geen geschiedenis om ze mee te vergelijken.
:::

## Volgende stappen

:::cards
- [Incident- en waarschuwingstemplates](/docs/monitor/incident-alert-templating): Zet de host en de waarde in de titels van waarschuwingen.
- [Logs-monitor](/docs/monitor/logs-monitor): Word gewaarschuwd op het volume en de inhoud van logs, per groep.
- [Host-monitor](/docs/monitor/host-monitor): Kant-en-klare controles van CPU, geheugen en schijf voor uw hosts.
- [OpenTelemetry](/docs/telemetry/open-telemetry): Stuur metrieken naar OneUptime.
:::
