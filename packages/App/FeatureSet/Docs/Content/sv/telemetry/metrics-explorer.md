# Mätvärdesutforskare

Mätvärden är siffrorna som dina tjänster och din infrastruktur rapporterar över tid: antal förfrågningar, latenser, CPU, ködjup. Mätvärdesutforskaren visar varje mätvärde som ditt projekt tar emot, visar vilket som helst av dem i ett diagram, kombinerar dem med formler och gör om ett diagram till en monitor eller en widget på en instrumentpanel.

:::cards
- [Hitta ett mätvärde](#hitta-ett-mätvärde): Sök i listan över namn på mätvärden.
- [Visa ett mätvärde i ett diagram](#visa-ett-mätvärde-i-ett-diagram): Aggregera, filtrera och gruppera en fråga.
- [Kombinera frågor med en formel](#kombinera-frågor-med-en-formel): Felfrekvenser och andra kvoter.
- [Använd det du har visat i diagrammet](#använd-det-du-har-visat-i-diagrammet): En monitor, en widget på en instrumentpanel eller en länk.
- [Förbättra mätvärden och lägg till de som saknas med AI](#förbättra-mätvärden-och-lägg-till-de-som-saknas-med-ai): Pull requests som åtgärdar dina mätvärden och lägger till dem en tjänst saknar.
:::

## Så fungerar utforskaren

Utforskaren har två nivåer. Fliken **Tittare** visar mätvärdena som ditt projekt tar emot. Klicka på ett, så öppnas utforskaren med en fråga för det: ett mätvärde, hur det aggregeras, och hur det filtreras och grupperas. Varje fråga är en variabel, `a`, `b` och så vidare, som en formel kan använda.

```mermaid title="Från frågor om mätvärden till ett diagram, en monitor eller en instrumentpanel"
flowchart TB
    a["Fråga a: förfrågningar,<br/>aggregerad med Sum"] --> f["Formel:<br/>$b / $a * 100"]
    b["Fråga b: fel,<br/>aggregerad med Sum"] --> f
    f --> chart["Diagram: felfrekvens<br/>i procent"]
    chart --> monitor["En monitor för<br/>mätvärden"]
    chart --> dash["En widget på en<br/>instrumentpanel"]
```

Utforskaren har sex flikar:

| Flik | Vad den är till för |
| --- | --- |
| **Tittare** | Listan över mätvärden, vart och ett med ett litet diagram och sitt senaste värde. Den öppnas på den senaste timmen. |
| **Insikter** | Vilka tjänster som rapporterar mätvärden, och hur många. |
| **AI** | Problemen som OneUptime hittar i dina mätvärden (för många värden, histogram-buckets som inte passar, saknade mätvärden), och vad OneUptime AI gjorde åt dem. Se [Förbättra mätvärden och lägg till de som saknas med AI](#förbättra-mätvärden-och-lägg-till-de-som-saknas-med-ai). |
| **PromQL** | Fråga efter dina mätvärden med PromQL, frågespråket i Prometheus, och anslut Grafana till dem. Se [Fråga efter mätvärden med PromQL](/docs/telemetry/promql). |
| **Installationsguide** | Hur du skickar mätvärden med OpenTelemetry med en av dina intagningsnycklar. |
| **Inställningar** | **Pipelineregler** och **Inspelningsregler**: vad som händer med mätvärden när de kommer in. |

## Innan du börjar

- **Mätvärden som kommer in.** Skicka dem med [OpenTelemetry](/docs/telemetry/open-telemetry), eller från en agent som [OpenTelemetry Collector för värdar](/docs/telemetry/host-otel-collector) eller [Kubernetes-agenten](/docs/telemetry/kubernetes-agent). Tills de första data kommer erbjuder den här sidan **Guidad installation**, som tar dig från dina första loggar, mätvärden och spår till larm på dem, bredvid **Skicka dina första mätvärden**, installationsguiden ensam.
- **En roll som får läsa telemetri.** Projektägare, Projektadministratör, Projektmedlem, Tittare, Telemetriadministratör, Telemetrimedlem eller Telemetritittare, eller en anpassad roll med behörigheten Read Metrics. Se [Telemetri](/docs/permissions/index#telemetri) för vilka mätvärden den läser.

## Hitta ett mätvärde

Gå till **Produkter → Observerbarhet → Mätvärden**. **Tittare** visar varje mätvärde som ditt projekt har tagit emot, efter namn, vart och ett med ett litet diagram över tidsintervallet och sitt senaste värde.

- Sök i namnen med lösa ord eller `name:`, till exempel hittar `name:http.server` mätvärdet `http.server.request.duration`. Se [Söksyntax](/docs/telemetry/search-syntax#mätvärden).
- Filtrera på **Tjänst** i sidopanelen för att bara se de mätvärden som en tjänst rapporterar. Klicka på minustecknet bredvid en tjänst för att i stället dölja de mätvärden den rapporterar.
- Klicka på ett mätvärde för att visa det i ett diagram i utforskaren.

## Visa ett mätvärde i ett diagram

:::steps
### Öppna mätvärdet

Klicka på mätvärdet i **Tittare**. Utforskaren öppnas med en fråga, `a`, för listans tidsintervall och filter.

### Välj hur det ska aggregeras

Under **Aggregera efter** väljer du hur värdena i varje punkt i diagrammet kombineras: Avg, som är standard, Sum, Min, Max, Count, eller en percentil, P50, P75, P90, P95 eller P99. En percentil av ett histogram, till exempel varaktigheten för en förfrågan, räknas ut från dess hinkar.

### Filtrera och gruppera det

Öppna **Filter och gruppering**. **Filtrera på attribut** behåller de datapunkter vars attribut matchar, till exempel en viss `http.route`, och **Gruppera efter** ritar en linje per värde av de attribut du väljer, till exempel en linje per värd.

### Justera diagrammet

Öppna **Visningsinställningar** för att välja **Diagramtyp** (linje, yta eller stapel), rita en **Varningströskel** och ett **Kritiskt tröskelvärde** i diagrammet, eller slå på **Räkna om till takt per sekund**.
:::

> [!TIP]
> En räknare som bara ökar, som `system.disk.io`, läses bäst som en takt. Slå på **Räkna om till takt per sekund** för att visa hur snabbt den ändras i stället för dess löpande summa; utforskaren föreslår det när den känner igen en sådan räknare.

Ett histogram, till exempel varaktigheten för en förfrågan, läses utifrån det som mättes i varje steg i diagrammet, även när din tjänst skickar löpande summor, som OpenTelemetrys SDK:er och Prometheus gör om inget annat anges. Ett stegs medelvärde, antal och percentiler är de för dess egna förfrågningar, och ett steg utan förfrågningar har varken medelvärde eller percentil. **Count** med **Räkna om till takt per sekund** visar förfrågningar per sekund. En löpande summa innehåller inte ett stegs lägsta och högsta värde, så **Min** och **Max** läser dem från de hinkar som fylldes i det, så exakt som hinkarna är.

Varje fråga ritar sitt eget diagram. För att rita en fråga i samma diagram som den före den slår du på **Lägg över föregående fråga** i dess **Visningsinställningar**.

Ett överlagrat diagram läser sin vänstra värdeaxel i sin första frågas enhet och räknar om en fråga i en annan enhet av samma slag till den, som megabyte i ett diagram i gigabyte. En fråga i en enhet av ett annat slag, som byte i ett diagram i procent, ritas mot en andra värdeaxel till höger i diagrammet, i sin egen enhet, och förklaringen under diagrammet anger vilken axel varje serie ritas mot. Bara ett tredje slags enhet passar inte på någon av axlarna: den ritas på en egen skala, utan axel, och både diagrammet och brytaren säger det. Läs av dess värden i förklaringen och verktygstipset.

## Kombinera frågor med en formel

:::steps
### Lägg till frågorna

Klicka på **Lägg till mätvärde** för varje mätvärde du behöver. De nya frågorna heter `b`, `c` och så vidare.

### Lägg till en formel

Klicka på **Lägg till formel** och skriv **Formel** med frågornas variabler, operatorerna `+`, `-`, `*`, `/`, `%` och `^`, och parenteser. För en felfrekvens i procent skriver du `$b / $a * 100`.
:::

En variabel kan skrivas med eller utan sitt `$`, med stora eller små bokstäver. En formel som nämner en fråga som du inte har definierat säger det i stället för att rita.

En fråga som räknar det som hände, summan eller antalet av en räknare eller ett histogram, har ingen datapunkt i ett steg där inget hände, så en formel läser den som 0 där: `$b / $a * 100` ritar 0 i ett steg utan misslyckanden. En mätare, ett medelvärde eller en percentil utan datapunkt är okänd, och formeln utelämnar det steget. Den utelämnar också ett steg där ingen av dess frågor har en datapunkt, och ett som slutade för mindre än en minut sedan, vars sista datapunkter fortfarande kan vara på väg.

En serie som en collector har markerat som inaktuell, eftersom skrapningen misslyckades eller serien har försvunnit, har ingen datapunkt från det ögonblicket fram till nästa värde. Ett diagram visar en lucka där, aldrig en 0, och ett medelvärde, ett minimum eller ett antal för steget läser bara de verkliga värdena.

## Utforska runt ett diagram

Knapparna ovanför diagrammen arbetar med tidsintervallet du tittar på:

| Knapp | Vad den gör |
| --- | --- |
| **Loggar** | Öppnar [Loggutforskare](/docs/telemetry/logs-explorer) för det här tidsintervallet och dina filter. |
| **Spår** | Öppnar [Spårutforskare](/docs/telemetry/traces-explorer) för det här tidsintervallet och dina filter. |
| **Utreda** | Öppnar en sidopanel med loggarna, spåren och undantagen från det här tidsintervallet. |
| **Händelser** | Markerar incidenterna och larmen från det här tidsintervallet i diagrammen. |
| **Compare** | Ritar den föregående perioden i varje diagram som en streckad linje, så att du ser vad som har ändrats. |

Dra över ett diagram för att zooma in på ett ögonblick, och dubbelklicka för att zooma ut igen: se [Zooma in på ett tidsintervall](/docs/telemetry/charts-and-time-ranges).

## Använd det du har visat i diagrammet

- **Åtgärder → Skapa monitor från den här vyn** öppnar en ny monitor för mätvärden med de här frågorna och formlerna ifyllda. Se [Metrikövervakning](/docs/monitor/metrics-monitor).
- **Åtgärder → Lägg till i instrumentpanel** lägger till diagrammet på en instrumentpanel som du väljer. Du behöver behörighet att redigera den instrumentpanelen.
- **Kopiera länk** kopierar en länk till exakt den här vyn: frågor, formler och tidsintervall.
- **Sparade vyer** behåller vyn under ett namn för alla i projektet. **Tittare** har egna sparade vyer för sin sökning och sina filter. Sparade vyer fungerar som i [Loggutforskare](/docs/telemetry/logs-explorer#spara-en-vy).

## Insikter i mätvärden

Fliken **Insikter** räknar mätvärdena i ett tidsintervall: **Aktiva mätvärden**, **Rapporterande tjänster** och genomsnittet per tjänst. Den delar in mätvärdena i kategorier och visar tjänsterna som rapporterar dem. När ett tidsintervall innehåller för mycket för att räknas på en gång beskriver fliken den senaste delen och anger från när.

## Förbättra mätvärden och lägg till de som saknas med AI

Varje timme går OneUptime igenom mätvärdena som dina tjänster skickade under den senaste timmen efter sådana som registrerar för många värden, histogram vars buckets inte passar och hårt belastade tjänster som inte skickar några mätvärden för sina förfrågningar. Det den hittar registrerar den som AI-insikter, med bevisen. Sedan undersöker OneUptime AI varje fynd och öppnar en pull request som åtgärdar det när åtgärdande är påslaget. Inget slås någonsin ihop: ditt team granskar varje pull request.

Varje timme läser OneUptime noggrant upp till 10 av de mätvärden som dina tjänster skickade minst 1 000 datapunkter för, och registrerar fyra sorters fynd:

| Fynd | När OneUptime registrerar det | Pull requesten |
| --- | --- | --- |
| **Hög kardinalitet** | Ett attribut som koden sätter på ett av de mätvärdena fick 1 000 eller fler värden under timmen, till exempel användar-ID:n eller fullständiga URL:er, så att varje värde blir en egen serie. Eller så är 50 eller fler av en tjänsts mätvärdesnamn ett och samma namn med ett annat ID i. | Slutar registrera värdet på mätvärdet, eller tar bort ID:na ur dess namn. |
| **Fel histogram-buckets** | Ett av de mätvärdena är ett histogram som registrerade 1 000 eller fler värden, och 90 % eller fler av dem hamnade i dess minsta bucket eller över dess största, eller så har det inga buckets, så att dess percentiler inte går att skilja åt. | Ger histogrammet buckets som passar dess värden, eller rättar dess enhet. |
| **Saknade mätvärden** | En tjänst skickade 1 000 eller fler spans under timmen och har aldrig skickat ett mätvärde. | Lägger till antalet förfrågningar, felen och varaktigheten för dess mest belastade operationer som mätvärden. |
| **Saknade förfrågningsmätvärden** | En tjänst skickade 1 000 eller fler spans under timmen, och även mätvärden, men har aldrig skickat ett förfrågningsmätvärde för de HTTP-förfrågningar, RPC-anrop eller meddelanden den hanterar, till exempel `http.server.request.duration`. | Lägger till de förfrågningsmätvärdena med OpenTelemetry-instrumenteringen för dess ramverk. |

Har fler mätvärden så många datapunkter fortsätter de följande timmarna med dem som lästes för längst sedan, och ett mätvärde som ännu inte har lästs kommer först. Mätvärden vars namn bara skiljer sig i ett ID läses som ett. **Saknade mätvärden** och **Saknade förfrågningsmätvärden** registreras vart och ett för upp till tre tjänster i timmen, och de följande timmarna fortsätter med de andra.

Ett fynd lagrar aldrig ett attributs värden: bara attributets namn, hur många värden det fick och hur de ser ut.

### Slå på det

**Mätvärden → AI → Inställningar** har två reglage: **Hitta mätvärdesproblem och saknade mätvärden**, på som standard för varje projekt (skrivskyddat; ändrar ingen kod), och **Förbättra mätvärden och lägg till de som saknas med pull requests**, av tills du slår på det. När **Aktivera AI** är av hittas problem i dina mätvärden fortfarande, men OneUptime AI gör ingenting med dem. För att öppna pull requests behöver OneUptime AI ett repository anslutet i [Kod](/docs/ai/ai-agent): sidan säger först vad som saknas. Koden i varje repository ändras på den Runner som repositoryt väljer i Kod.

OneUptime AI öppnar själv högst 5 pull requests per dag (UTC), för all telemetri den åtgärdar tillsammans, en för varje fynd, och aldrig fler än ett repositorys gräns för öppna AI-pull requests.

### AI-regler

Utan regler undersöker OneUptime AI direkt varje problem i dina mätvärden och öppnar en pull request för vart och ett den kan åtgärda medan åtgärdande är påslaget. **AI-regler** under **Fler inställningar** begränsar det, i tre steg:

| Steg | Vad det avgör |
| --- | --- |
| **Matcha** | Vilka tjänster: de valda, de med vissa etiketter eller de vars namn matchar ett mönster. |
| **Utreda** | **Direkt**, eller **Bara om fortfarande hittad efter en väntetid**: ett problem som försvinner under väntetiden undersöks inte. |
| **Åtgärd** | **Åtgärda inte**, **Fråga innan något åtgärdas** eller **Åtgärda utan att fråga**. Att fråga först lämnar pull requesten till en person: fyndet erbjuder **Åtgärda med AI**. |

Under **Fler fält** väljer en regel de kodrepositorier, MCP-servrar och den LLM-leverantör som OneUptime AI får använda för den. Är inget valt får den använda alla, och projektets standard-LLM-leverantör. Regelns **AI-kontext** är [anteckningar om det den matchar](/docs/ai/ai-context#en-ai-regels-egna-anteckningar), som OneUptime AI läser efter projektets.

### Se vad den gjorde

- **Mätvärden → AI → Insikter** visar vad OneUptime hittade, varje fynd med sina bevis och **Öppna i Mätvärden**, som öppnar dess mätvärde för dess tjänst, från timmen då det hittades. En tjänst utan mätvärden, eller utan mätvärden för sina förfrågningar, erbjuder i stället **Öppna i Spår**: de spans som dess mätvärden skulle mäta.
- **Mätvärden → AI → Aktivitet** visar varje utredning och varje pull request, nyast först, med hur var och en står och vad varje utredning hittade. En pull request visar hur dess uppgift i Code står nu: en åtgärd som begärdes igen med Försök igen efter att den misslyckades visas inte längre som misslyckad och anger den pull request den öppnade.
- I Kod säger uppgiften att OneUptime startade den, med en länk till dess fynd, och pull requesten säger varför den öppnades.

### Registrera förfrågningsmätvärden utan att ändra kod

Ett fynd av typen **Saknade mätvärden** eller **Saknade förfrågningsmätvärden** erbjuder **Utan att ändra kod** bredvid **Åtgärda med AI**: den OpenTelemetry Collector som dina spår passerar registrerar förfrågningsmätvärdena från dem. **Visa collector-steget** ger raderna att lägga till, `spanmetrics` som exporter i traces-pipelinen och som receiver i metrics-pipelinen:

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

Starta om collectorn. Varje tjänst vars spår passerar genom den skickar då `traces.span.metrics.calls` och `traces.span.metrics.duration` (i sekunder) för varje operation, span-typ och status, och OneUptime hittar inte längre problemet, så lös fyndet. Connectorn räknar varje span som collectorn tar emot, även sådana som en sampler senare släpper. En tjänst som skickar direkt till OneUptime behöver först en collector framför sig: se [Skicka via en OpenTelemetry Collector](/docs/telemetry/open-telemetry#skicka-via-en-opentelemetry-collector).

## Vad som händer med mätvärden när de kommer in

**Mätvärden → Inställningar → Pipelineregler** ändrar mätvärden när de kommer in, innan de lagras. Reglerna körs i listans ordning, som du ändrar genom att dra; en regel för en tjänst körs före reglerna för alla tjänster.

| Regeltyp | Vad den gör |
| --- | --- |
| Filter (tillåtelselista) | Behåller bara de datapunkter som matchar och kastar resten. |
| Kassera | Kastar de datapunkter som matchar. |
| Byt namn på mätvärde | Byter namn på mätvärdet. |
| Byt namn på attribut | Byter namn på ett attributs nyckel i matchande datapunkter. |
| Lägg till attribut | Lägger till ett attribut i matchande datapunkter. |
| Ta bort attribut | Tar bort ett attribut, till exempel ett med för många värden för att vara användbart. |
| Maskera attribut | Ersätter ett attributs värde med en platshållare. |
| Stickprov | Behåller en procentandel av de matchande datapunkterna. |

En regel verkar på varje datapunkt, eller bara på dem som dess filter matchar. Ett filter jämför mätvärdets namn eller ett attribut med ett värde eller ett reguljärt uttryck, eller frågar med **Matchar mönstertyp** om det innehåller en e-postadress, ett kreditkortsnummer, ett socialförsäkringsnummer, ett telefonnummer, en IP-adress, ett postnummer eller en koordinat, hittad så som en rensningsregel för loggar eller spår med den **Mönstertyp** hittar den, under attributets nyckel: ett nationellt telefonnummer ensamt under `user.phone` är ett sådant, och det är även en amerikansk ZIP-kod ensam under `address.zip`. Ett attribut som innehåller en lista eller en map läses som den JSON-text det lagras som, av **Matchar mönstertyp** och av ett reguljärt uttryck, så att ett telefonnummer som skickas som tal i `[{"system": "phone", "value": 2012345678}]` är ett sådant. Regeln **Maskera attribut** som [Datasäkerhet](/docs/data-security/telemetry) skapar för en IP-adress, en e-postadress, ett kortnummer, ett telefonnummer, ett socialförsäkringsnummer, ett postnummer eller en exakt position i ett attribut använder det. En regel av typen Kassera, Ta bort attribut eller Maskera attribut, som döljer data, matchar också sitt reguljära uttryck i ett värde som läses som Datasäkerhet läser det: med dess procentkodade tecken lästa, som ett formulär skriver en URL:s frågesträng, med ett plustecken för varje mellanslag, med alla skriftsystems siffror lästa som ASCII-siffror, med ett nummers tecken och avgränsare med full bredd och de andra strecken mellan dess siffror lästa som ASCII-tecken och med bokstäver med full bredd lästa som ASCII-tecken. De andra reglerna matchar värdet som det är skrivet.

**Mätvärden → Inställningar → Inspelningsregler** räknar ut nya mätvärden från andra mätvärden, varje minut. Se [Inspelningsregler för loggar](/docs/telemetry/log-recording-rules) för hur inspelningsregler fungerar. En regel läser ett histogram, ett exponentiellt histogram eller en summary efter de enskilda mätningarna, precis som ett diagram över samma mätvärde: **Antal** är hur många mätningar det var, **Genomsnitt** är deras summa delad med antalet, och **Minimum** och **Maximum** är den minsta och den största av dem, i den mån datapunkterna anger dem. En regel som skapats via API:et kan också spela in en percentil, `P50`, `P75`, `P90`, `P95` eller `P99`, som räknas ut från hinkarna eller från kvantilerna i en summary.

## Felsökning

:::details En räknares diagram går bara uppåt
Det är en kumulativ räknare. Slå på **Räkna om till takt per sekund** i frågans **Visningsinställningar**.
:::

:::details Listan säger att inga mätvärden hittades
Rensa först din sökning och dina filterchips. Om listan fortfarande är tom har inga mätvärden nått OneUptime ännu: jämför din konfiguration med **Installationsguide**.
:::

:::details En tjänsts mätvärden saknas
Filtrera **Tittare** på den **Tjänst** och vidga tidsintervallet. Om de fortfarande saknas kan din rolls omfång utesluta den tjänsten: se [Telemetri](/docs/permissions/index#telemetri).
:::

## Nästa steg

:::cards
- [Metrikövervakning](/docs/monitor/metrics-monitor): Få ett larm när ett mätvärde passerar en tröskel.
- [Skapa en instrumentpanel](/docs/dashboards/authoring): Ställ dina diagram bredvid varandra.
- [Söksyntax](/docs/telemetry/search-syntax): Varje filter som sökrutan förstår.
:::
