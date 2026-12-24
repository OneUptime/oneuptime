# Metrikudforsker

Metrikker er de tal, dine tjenester og din infrastruktur rapporterer over tid: antal forespørgsler, latenser, CPU, kødybde. Metrikudforskeren viser hver metrik, dit projekt modtager, viser en hvilken som helst af dem i et diagram, kombinerer dem med formler og gør et diagram til en monitor eller en dashboard-widget.

:::cards
- [Find en metrik](#find-en-metrik): Søg i listen over metriknavne.
- [Vis en metrik i et diagram](#vis-en-metrik-i-et-diagram): Aggregér, filtrér og gruppér en forespørgsel.
- [Kombinér forespørgsler med en formel](#kombinér-forespørgsler-med-en-formel): Fejlrater og andre forhold.
- [Brug det, du har vist i diagrammet](#brug-det-du-har-vist-i-diagrammet): En monitor, en dashboard-widget eller et link.
- [Forbedr metrikker og tilføj de manglende med AI](#forbedr-metrikker-og-tilføj-de-manglende-med-ai): Pull requests, der retter dine metrikker og tilføjer dem, en tjeneste mangler.
:::

## Sådan virker udforskeren

Udforskeren har to niveauer. Fanen **Seer** viser de metrikker, dit projekt modtager. Klik på en, og metrikudforskeren åbner med en forespørgsel til den: en metrik, hvordan den aggregeres, og hvordan den filtreres og grupperes. Hver forespørgsel er en variabel, `a`, `b` og så videre, som en formel kan bruge.

```mermaid title="Fra metrikforespørgsler til et diagram, en monitor eller et dashboard"
flowchart TB
    a["Forespørgsel a: kald,<br/>aggregeret med Sum"] --> f["Formel:<br/>$b / $a * 100"]
    b["Forespørgsel b: fejl,<br/>aggregeret med Sum"] --> f
    f --> chart["Diagram: fejlrate<br/>i procent"]
    chart --> monitor["En metrik-monitor"]
    chart --> dash["En dashboard-widget"]
```

Udforskeren har seks faner:

| Fane | Hvad den bruges til |
| --- | --- |
| **Seer** | Listen over metrikker, hver med et lille diagram og sin seneste værdi. Den åbner på den seneste time. |
| **Indsigter** | Hvilke tjenester der rapporterer metrikker, og hvor mange. |
| **AI** | De problemer, OneUptime finder i dine metrikker (for mange værdier, histogram-buckets, der ikke passer, manglende metrikker), og hvad OneUptime AI gjorde ved dem. Se [Forbedr metrikker og tilføj de manglende med AI](#forbedr-metrikker-og-tilføj-de-manglende-med-ai). |
| **PromQL** | Forespørg dine metrikker med PromQL, Prometheus' forespørgselssprog, og forbind Grafana til dem. Se [Forespørg metrikker med PromQL](/docs/telemetry/promql). |
| **Opsætningsvejledning** | Sådan sender du metrikker med OpenTelemetry med en af dine indtagelsesnøgler. |
| **Indstillinger** | **Pipelineregler** og **Optagelsesregler**: hvad der sker med metrikker, når de ankommer. |

## Før du begynder

- **Metrikker, der ankommer.** Send dem med [OpenTelemetry](/docs/telemetry/open-telemetry) eller fra en agent som [OpenTelemetry-collectoren til værter](/docs/telemetry/host-otel-collector) eller [Kubernetes-agenten](/docs/telemetry/kubernetes-agent). Indtil de første data kommer, tilbyder denne side **Guidet opsætning**, som fører dig fra dine første protokoller, metrikker og spor til advarsler om dem, ved siden af **Send dine første metrikker**, opsætningsguiden alene.
- **En rolle, der må læse telemetri.** Projektejer, Projektadministrator, Projektmedlem, Seer, Telemetriadministrator, Telemetrimedlem eller Telemetriseer, eller en brugerdefineret rolle med tilladelsen Read Metrics. Se [Telemetri](/docs/permissions/index#telemetri) om, hvilke metrikker den læser.

## Find en metrik

Gå til **Produkter → Observabilitet → Metrikker**. **Seer** viser hver metrik, dit projekt har modtaget, efter navn, hver med et lille diagram over tidsintervallet og sin seneste værdi.

- Søg i navne med løse ord eller `name:`, for eksempel finder `name:http.server` metrikken `http.server.request.duration`. Se [Søgesyntaks](/docs/telemetry/search-syntax#metrikker).
- Filtrér efter **Tjeneste** i sidepanelet for kun at se de metrikker, én tjeneste rapporterer. Klik på minustegnet ved siden af en tjeneste for i stedet at skjule de metrikker, den rapporterer.
- Klik på en metrik for at vise den i metrikudforskeren.

## Vis en metrik i et diagram

:::steps
### Åbn metrikken

Klik på metrikken i **Seer**. Udforskeren åbner med én forespørgsel, `a`, for listens tidsinterval og filtre.

### Vælg, hvordan den aggregeres

Under **Aggreger efter** vælger du, hvordan værdierne i hvert punkt i diagrammet kombineres: Avg, som er standard, Sum, Min, Max, Count eller en percentil, P50, P75, P90, P95 eller P99. En percentil af en histogrammetrik, såsom en forespørgsels varighed, beregnes ud fra dens buckets.

### Filtrér og gruppér den

Åbn **Filtre og gruppering**. **Filtrer efter attributter** beholder de datapunkter, hvis attributter passer, såsom én bestemt `http.route`, og **Gruppér efter** tegner én linje pr. værdi af de attributter, du vælger, såsom én linje pr. vært.

### Tilpas diagrammet

Åbn **Visningsindstillinger** for at vælge **Diagramtype** (linje, område eller søjler), tegne en **Advarselstærskel** og en **Kritisk tærskel** i diagrammet eller slå **Omregn til rate pr. sekund** til.
:::

> [!TIP]
> En tæller, der kun stiger, såsom `system.disk.io`, læses bedst som en rate. Slå **Omregn til rate pr. sekund** til for at vise, hvor hurtigt den ændrer sig, i stedet for dens løbende total; udforskeren foreslår det, når den genkender sådan en tæller.

Et histogram, såsom en forespørgsels varighed, læses ud fra det, der blev målt i hvert trin af diagrammet, også når din tjeneste sender løbende totaler, som OpenTelemetry-SDK'er og Prometheus gør, medmindre de får andet at vide. Et trins gennemsnit, antal og percentiler er dem for dets egne forespørgsler, og et trin uden en forespørgsel har hverken gennemsnit eller percentil. **Count** med **Omregn til rate pr. sekund** viser forespørgsler pr. sekund. En løbende total indeholder ikke et trins laveste og højeste værdi, så **Min** og **Max** læser dem ud fra de buckets, der blev fyldt i det, så præcist som dens buckets er.

Hver forespørgsel tegner sit eget diagram. For at tegne en forespørgsel i samme diagram som den forrige skal du slå **Læg oven på forrige forespørgsel** til i dens **Visningsindstillinger**.

Et overlejret diagram aflæser sin venstre værdiakse i sin første forespørgsels enhed og omregner en forespørgsel i en anden enhed af samme slags til den, som megabyte i et diagram i gigabyte. En forespørgsel i en enhed af en anden slags, som bytes i et diagram i procent, tegnes mod en ekstra værdiakse i diagrammets højre side, i sin egen enhed, og forklaringen under diagrammet siger, hvilken akse hver serie tegnes mod. Kun en tredje slags enhed passer til ingen af akserne: den tegnes på sin egen skala, uden akse, og både diagrammet og kontakten siger det. Aflæs dens værdier i forklaringen og værktøjstippet.

## Kombinér forespørgsler med en formel

:::steps
### Tilføj forespørgslerne

Klik på **Tilføj metrik** for hver metrik, du har brug for. De nye forespørgsler hedder `b`, `c` og så videre.

### Tilføj en formel

Klik på **Tilføj formel**, og skriv **Formel** med forespørgslernes variabler, operatorerne `+`, `-`, `*`, `/`, `%` og `^` samt parenteser. For en fejlrate i procent skriver du `$b / $a * 100`.
:::

En variabel kan skrives med eller uden sit `$`, med store eller små bogstaver. En formel, der nævner en forespørgsel, du ikke har defineret, siger det i stedet for at tegne.

En forespørgsel, der tæller, hvad der skete, summen eller antallet af en tæller eller et histogram, har intet datapunkt i et trin, hvor intet skete, så en formel læser den som 0 der: `$b / $a * 100` tegner 0 i et trin uden fejl. En måler, et gennemsnit eller en percentil uden datapunkt er ukendt, og formlen udelader det trin. Den udelader også et trin, som ingen af dens forespørgsler har et datapunkt i, og et, der sluttede for mindre end et minut siden, hvis sidste datapunkter stadig kan være på vej.

En serie, som en collector har markeret som forældet, fordi dens scrape fejlede eller serien er forsvundet, har intet datapunkt fra det øjeblik og indtil dens næste værdi. Et diagram viser et hul der, aldrig et 0, og et gennemsnit, et minimum eller et antal for trinnet læser kun de faktiske værdier.

## Udforsk omkring et diagram

Knapperne over diagrammerne arbejder med det tidsinterval, du kigger på:

| Knap | Hvad den gør |
| --- | --- |
| **Protokoller** | Åbner [Protokoludforsker](/docs/telemetry/logs-explorer) for dette tidsinterval og dine filtre. |
| **Spor** | Åbner [Sporudforsker](/docs/telemetry/traces-explorer) for dette tidsinterval og dine filtre. |
| **Undersøge** | Åbner et sidepanel med protokollerne, sporene og undtagelserne fra dette tidsinterval. |
| **Begivenheder** | Markerer hændelserne og advarslerne fra dette tidsinterval i diagrammerne. |
| **Compare** | Tegner den forrige periode som en stiplet linje i hvert diagram, så du kan se, hvad der ændrede sig. |

Træk hen over et diagram for at zoome ind på et øjeblik, og dobbeltklik for at zoome ud igen: se [Zoom ind på et tidsinterval](/docs/telemetry/charts-and-time-ranges).

## Brug det, du har vist i diagrammet

- **Handlinger → Opret monitor fra denne visning** åbner en ny metrik-monitor, hvor disse forespørgsler og formler allerede er udfyldt. Se [Metrik-monitor](/docs/monitor/metrics-monitor).
- **Handlinger → Tilføj til dashboard** tilføjer diagrammet til et dashboard, du vælger. Du skal have tilladelse til at redigere det dashboard.
- **Kopiér link** kopierer et link til præcis denne visning: forespørgsler, formler og tidsinterval.
- **Gemte visninger** gemmer visningen under et navn til alle i projektet. **Seer** har sine egne gemte visninger til sin søgning og sine filtre. Gemte visninger fungerer som i [Protokoludforsker](/docs/telemetry/logs-explorer#gem-en-visning).

## Indsigter i metrikker

Fanen **Indsigter** tæller metrikkerne i et tidsinterval: **Aktive metrikker**, **Rapporterende tjenester** og gennemsnittet pr. tjeneste. Den inddeler metrikkerne i kategorier og viser de tjenester, der rapporterer dem. Når et tidsinterval rummer for meget til at blive talt på én gang, beskriver fanen den nyeste del og angiver, hvornår den begynder.

## Forbedr metrikker og tilføj de manglende med AI

Hver time gennemgår OneUptime de metrikker, dine tjenester har sendt i den seneste time, for dem, der registrerer for mange værdier, histogrammer, hvis buckets ikke passer, og travle tjenester, der ikke sender nogen metrikker for deres anmodninger. Det, den finder, gemmer den som AI-indsigter med beviserne. Derefter undersøger OneUptime AI hver enkelt og åbner en pull request, der retter det, når rettelse er slået til. Intet bliver nogensinde flettet: dit team gennemgår hver pull request.

Hver time læser OneUptime grundigt op til 10 af de metrikker, dine tjenester sendte mindst 1.000 datapunkter for, og opretter fire slags fund:

| Fund | Hvornår OneUptime opretter det | Pull requesten |
| --- | --- | --- |
| **Høj kardinalitet** | En attribut, som koden sætter på en af disse metrikker, fik 1.000 eller flere værdier i timen, såsom bruger-id'er eller fulde URL'er, så hver værdi bliver sin egen serie. Eller 50 eller flere af en tjenestes metriknavne er ét navn med et forskelligt id i. | Holder op med at registrere værdien på metrikken, eller tager id'erne ud af dens navne. |
| **Forkerte histogram-buckets** | En af disse metrikker er et histogram, der registrerede 1.000 eller flere værdier, og 90 % eller flere af dem faldt i dets mindste bucket eller over dets største, eller det har ingen buckets, så dets percentiler ikke kan skelnes fra hinanden. | Giver histogrammet buckets, der passer til dets værdier, eller retter dets enhed. |
| **Manglende metrikker** | En tjeneste sendte 1.000 eller flere spans i timen og har aldrig sendt en metrik. | Tilføjer antallet af forespørgsler, fejlene og varigheden af dens travleste operationer som metrikker. |
| **Manglende anmodningsmetrikker** | En tjeneste sendte 1.000 eller flere spans i timen, og også metrikker, men har aldrig sendt en anmodningsmetrik for de HTTP-anmodninger, RPC-kald eller beskeder, den håndterer, som `http.server.request.duration`. | Tilføjer disse anmodningsmetrikker med OpenTelemetry-instrumenteringen til dens framework. |

Har flere metrikker så mange datapunkter, fortsætter de næste timer med dem, der er læst for længst siden, og en metrik, der endnu ikke er læst, kommer først. Metrikker, hvis navne kun adskiller sig ved et id, læses som én. **Manglende metrikker** og **Manglende anmodningsmetrikker** oprettes hver for op til tre tjenester i timen, og de næste timer fortsætter med de andre.

Et fund gemmer aldrig en attributs værdier: kun attributtens navn, hvor mange værdier den fik, og hvordan de ser ud.

### Slå det til

**Metrikker → AI → Indstillinger** rummer to kontakter: **Find metrikproblemer og manglende metrikker**, der er slået til som standard for alle projekter (skrivebeskyttet; ændrer ingen kode), og **Forbedr metrikker og tilføj de manglende med pull requests**, der er slået fra, indtil du slår den til. Er **Aktivér AI** slået fra, findes problemer i dine metrikker stadig, men OneUptime AI gør intet med dem. For at åbne pull requests skal OneUptime AI have et repository forbundet i [Kode](/docs/ai/ai-agent): siden siger først, hvad der mangler. Koden i hvert repository ændres på den Runner, som repositoryet vælger i Kode.

OneUptime AI åbner selv højst 5 pull requests om dagen (UTC), for al den telemetri, den retter, tilsammen, én for hvert fund, og aldrig flere end et repositorys grænse for åbne AI-pull requests.

### AI-regler

Uden regler undersøger OneUptime AI straks hvert problem i dine metrikker og åbner en pull request for hvert, den kan rette, mens rettelse er slået til. **AI-regler** under **Yderligere indstillinger** indsnævrer det, i tre trin:

| Trin | Hvad det afgør |
| --- | --- |
| **Match** | Hvilke tjenester: de valgte, dem med bestemte etiketter eller dem, hvis navn passer til et mønster. |
| **Undersøge** | **Med det samme** eller **Kun hvis stadig fundet efter en ventetid**: et problem, der forsvinder i ventetiden, undersøges ikke. |
| **Rettelse** | **Ret ikke**, **Spørg, før der rettes** eller **Ret uden at spørge**. At spørge først overlader pull requesten til en person: fundet tilbyder **Ret med AI**. |

Under **Flere felter** vælger en regel de koderepositorier, MCP-servere og den LLM-udbyder, som OneUptime AI må bruge for den. Er intet valgt, må den bruge dem alle og projektets standard-LLM-udbyder. Dens **AI-kontekst** er [noter om det, den matcher](/docs/ai/ai-context#en-ai-regels-egne-noter), som OneUptime AI læser efter projektets.

### Se, hvad den gjorde

- **Metrikker → AI → Indsigter** viser, hvad OneUptime fandt, hvert fund med sine beviser og **Åbn i Metrikker**, som åbner dets metrik for dets tjeneste fra den time, det blev fundet i. En tjeneste uden metrikker, eller uden metrikker for sine anmodninger, tilbyder i stedet **Åbn i Spor**: de spans, dens metrikker ville måle.
- **Metrikker → AI → Aktivitet** viser hver undersøgelse og hver pull request, nyeste først, med status for hver og det, hver undersøgelse fandt. En pull request siger, hvordan dens opgave i Code står nu: en rettelse, der blev bedt om igen med Prøv igen, efter at den mislykkedes, står ikke længere som mislykket og nævner den pull request, den åbnede.
- I Kode siger opgaven, at OneUptime startede den, med et link til dens fund, og pull requesten siger, hvorfor den blev åbnet.

### Registrer anmodningsmetrikker uden at ændre kode

Et fund af typen **Manglende metrikker** eller **Manglende anmodningsmetrikker** tilbyder **Uden at ændre kode** ved siden af **Ret med AI**: den OpenTelemetry Collector, dine traces går igennem, registrerer anmodningsmetrikkerne ud fra dem. **Vis collector-trinnet** giver de linjer, du skal tilføje, `spanmetrics` som exporter i traces-pipelinen og som receiver i metrics-pipelinen:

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

Genstart collectoren. Hver tjeneste, hvis traces går gennem den, sender derefter `traces.span.metrics.calls` og `traces.span.metrics.duration` (i sekunder) for hver operation, span-type og status, og OneUptime finder ikke længere problemet, så løs fundet. Connectoren tæller hvert span, collectoren modtager, også dem, en sampler senere smider væk. En tjeneste, der sender direkte til OneUptime, skal først have en collector foran sig: se [Send via en OpenTelemetry Collector](/docs/telemetry/open-telemetry#send-via-en-opentelemetry-collector).

## Hvad der sker med metrikker, når de ankommer

**Metrikker → Indstillinger → Pipelineregler** ændrer metrikker, når de ankommer, før de gemmes. Reglerne kører i listens rækkefølge, som du ændrer ved at trække; en regel for én tjeneste kører før reglerne for alle tjenester.

| Regeltype | Hvad den gør |
| --- | --- |
| Filter (tilladelsesliste) | Beholder kun de datapunkter, der passer, og kasserer resten. |
| Kassér | Kasserer de datapunkter, der passer. |
| Omdøb metrik | Omdøber metrikken. |
| Omdøb attribut | Omdøber en attributs nøgle på de datapunkter, der passer. |
| Tilføj attribut | Tilføjer en attribut til de datapunkter, der passer. |
| Fjern attribut | Fjerner en attribut, for eksempel en med for mange værdier til at være nyttig. |
| Redigér attribut bort | Erstatter en attributs værdi med en pladsholder. |
| Stikprøve | Beholder en procentdel af de datapunkter, der passer. |

En regel virker på hvert datapunkt, eller kun på dem, dens filtre matcher. Et filter sammenligner metrikkens navn eller én attribut med en værdi eller et regulært udtryk, eller spørger med **Matcher mønstertype**, om den indeholder en e-mailadresse, et kreditkortnummer, et personnummer, et telefonnummer, en IP-adresse, et postnummer eller en koordinat, fundet sådan som en rensningsregel for logs eller traces med den **Mønstertype** finder den, under attributtens nøgle: et nationalt telefonnummer alene under `user.phone` er et sådant, og det samme gælder en amerikansk ZIP-kode alene under `address.zip`. En attribut, der indeholder en liste eller et map, læses som den JSON-tekst, den er gemt som, af **Matcher mønstertype** og af et regulært udtryk, så et telefonnummer sendt som et tal i `[{"system": "phone", "value": 2012345678}]` er et sådant. Reglen **Redigér attribut bort**, som [Datasikkerhed](/docs/data-security/telemetry) opretter for en IP-adresse, en e-mailadresse, et kortnummer, et telefonnummer, et personnummer, et postnummer eller en præcis placering i en attribut, bruger den. En regel af typen Kassér, Fjern attribut eller Redigér attribut bort, som skjuler data, matcher også sit regulære udtryk i en værdi, der læses, som Datasikkerhed læser den: med dens procent-escapes læst, som en formular skriver en URL's forespørgselsstreng, med et plustegn for hvert mellemrum, med alle skrifters cifre læst som ASCII-cifre, med et nummers tegn og skilletegn i fuld bredde og de andre slags streger mellem dets cifre læst som ASCII-tegn og med bogstaver i fuld bredde læst som ASCII-tegn. De andre regler matcher værdien, som den er skrevet.

**Metrikker → Indstillinger → Optagelsesregler** beregner hvert minut nye metrikker ud fra andre metrikker. Se [Optagelsesregler for logs](/docs/telemetry/log-recording-rules) om, hvordan optagelsesregler virker. En regel læser et histogram, et eksponentielt histogram eller en summary ud fra de enkelte målinger, ligesom et diagram over samme metrik: **Antal** er, hvor mange der var, **Gennemsnit** er deres sum divideret med deres antal, og **Minimum** og **Maksimum** er den mindste og den største af dem, for så vidt datapunkterne angiver dem. En regel, der er oprettet via API'et, kan også optage en percentil, `P50`, `P75`, `P90`, `P95` eller `P99`, som beregnes ud fra buckets eller ud fra kvantilerne i en summary.

## Fejlfinding

:::details En tællers diagram stiger kun
Det er en kumulativ tæller. Slå **Omregn til rate pr. sekund** til i forespørgslens **Visningsindstillinger**.
:::

:::details Listen siger, at der ikke blev fundet nogen metrikker
Ryd først din søgning og dine filterchips. Er listen stadig tom, har ingen metrikker nået OneUptime endnu: sammenlign din opsætning med **Opsætningsvejledning**.
:::

:::details En tjenestes metrikker mangler
Filtrér **Seer** efter den **Tjeneste**, og udvid tidsintervallet. Mangler de stadig, udelader din rolles omfang måske den tjeneste: se [Telemetri](/docs/permissions/index#telemetri).
:::

## Næste skridt

:::cards
- [Metrik-monitor](/docs/monitor/metrics-monitor): Få besked, når en metrik krydser en grænse.
- [Opret et dashboard](/docs/dashboards/authoring): Sæt dine diagrammer side om side.
- [Søgesyntaks](/docs/telemetry/search-syntax): Hvert filter, søgefeltet forstår.
:::
