# Målingsutforsker

Målinger er tallene tjenestene og infrastrukturen din rapporterer over tid: antall forespørsler, latenser, CPU, kødybde. Målingsutforskeren viser hver måling prosjektet ditt mottar, viser hvilken som helst av dem i et diagram, kombinerer dem med formler og gjør et diagram om til en monitor eller en dashbord-widget.

:::cards
- [Finn en måling](#finn-en-måling): Søk i listen over målingsnavn.
- [Vis en måling i et diagram](#vis-en-måling-i-et-diagram): Aggreger, filtrer og grupper en spørring.
- [Kombiner spørringer med en formel](#kombiner-spørringer-med-en-formel): Feilrater og andre forholdstall.
- [Bruk det du har vist i diagrammet](#bruk-det-du-har-vist-i-diagrammet): En monitor, en dashbord-widget eller en lenke.
- [Forbedre målinger og legg til de som mangler med KI](#forbedre-målinger-og-legg-til-de-som-mangler-med-ki): Pull-forespørsler som retter målingene dine og legger til dem en tjeneste mangler.
:::

## Slik fungerer utforskeren

Utforskeren har to nivåer. Fanen **Leser** viser målingene prosjektet ditt mottar. Klikk på en, så åpnes målingsutforskeren med en spørring for den: en måling, hvordan den aggregeres, og hvordan den filtreres og grupperes. Hver spørring er en variabel, `a`, `b` og så videre, som en formel kan bruke.

```mermaid title="Fra målingsspørringer til et diagram, en monitor eller et dashbord"
flowchart TB
    a["Spørring a: kall,<br/>aggregert med Sum"] --> f["Formel:<br/>$b / $a * 100"]
    b["Spørring b: feil,<br/>aggregert med Sum"] --> f
    f --> chart["Diagram: feilrate<br/>i prosent"]
    chart --> monitor["En målingsmonitor"]
    chart --> dash["En dashbord-widget"]
```

Utforskeren har seks faner:

| Fane | Hva den er til |
| --- | --- |
| **Leser** | Listen over målinger, hver med et lite diagram og den siste verdien. Den åpner på siste time. |
| **Innsikt** | Hvilke tjenester som rapporterer målinger, og hvor mange. |
| **KI** | Problemene OneUptime finner i målingene dine (for mange verdier, histogrambøtter som ikke passer, manglende målinger), og hva OneUptime AI gjorde med dem. Se [Forbedre målinger og legg til de som mangler med KI](#forbedre-målinger-og-legg-til-de-som-mangler-med-ki). |
| **PromQL** | Spør etter målingene dine med PromQL, spørrespråket til Prometheus, og koble Grafana til dem. Se [Spør etter målinger med PromQL](/docs/telemetry/promql). |
| **Oppsettveiledning** | Hvordan du sender målinger med OpenTelemetry med en av inntaksnøklene dine. |
| **Innstillinger** | **Pipelineregler** og **Opptaksregler**: hva som skjer med målinger når de kommer inn. |

## Før du begynner

- **Målinger som kommer inn.** Send dem med [OpenTelemetry](/docs/telemetry/open-telemetry), eller fra en agent som [OpenTelemetry-collectoren for verter](/docs/telemetry/host-otel-collector) eller [Kubernetes-agenten](/docs/telemetry/kubernetes-agent). Til de første dataene kommer, tilbyr denne siden **Veiledet oppsett**, som tar deg fra de første loggene, målingene og sporene dine til varsler på dem, ved siden av **Send de første målingene dine**, oppsettsguiden alene.
- **En rolle som kan lese telemetri.** Prosjekteier, Prosjektadministrator, Prosjektmedlem, Leser, Telemetriadministrator, Telemetrimedlem eller Telemetrileser, eller en egendefinert rolle med tillatelsen Read Metrics. Se [Telemetri](/docs/permissions/index#telemetri) for hvilke målinger den leser.

## Finn en måling

Gå til **Produkter → Observerbarhet → Målinger**. **Leser** viser hver måling prosjektet ditt har mottatt, etter navn, hver med et lite diagram over tidsintervallet og den siste verdien.

- Søk i navn med løse ord eller `name:`, for eksempel finner `name:http.server` målingen `http.server.request.duration`. Se [Søkesyntaks](/docs/telemetry/search-syntax#målinger).
- Filtrer etter **Tjeneste** i sidepanelet for bare å se målingene én tjeneste rapporterer. Klikk på minustegnet ved siden av en tjeneste for i stedet å skjule målingene den rapporterer.
- Klikk på en måling for å vise den i målingsutforskeren.

## Vis en måling i et diagram

:::steps
### Åpne målingen

Klikk på målingen i **Leser**. Utforskeren åpnes med én spørring, `a`, for tidsintervallet og filtrene til listen.

### Velg hvordan den aggregeres

Under **Aggreger etter** velger du hvordan verdiene i hvert punkt i diagrammet kombineres: Avg, som er standard, Sum, Min, Max, Count eller en persentil, P50, P75, P90, P95 eller P99. En persentil av en histogrammåling, som varigheten til en forespørsel, regnes ut fra bøttene.

### Filtrer og grupper den

Åpne **Filtre og gruppering**. **Filtrer etter attributter** beholder datapunktene der attributtene passer, som én bestemt `http.route`, og **Grupper etter** tegner én linje per verdi av attributtene du velger, som én linje per vert.

### Juster diagrammet

Åpne **Visningsinnstillinger** for å velge **Diagramtype** (linje, område eller søyler), tegne en **Varselsterskel** og en **Kritisk terskel** i diagrammet, eller slå på **Gjør om til rate per sekund**.
:::

> [!TIP]
> En teller som bare øker, som `system.disk.io`, leses best som en rate. Slå på **Gjør om til rate per sekund** for å vise hvor fort den endrer seg i stedet for den løpende summen; utforskeren foreslår det når den kjenner igjen en slik teller.

Et histogram, som varigheten til en forespørsel, leses ut fra det som ble målt i hvert trinn av diagrammet, også når tjenesten din sender løpende summer, slik OpenTelemetry-SDK-er og Prometheus gjør når de ikke får beskjed om noe annet. Gjennomsnittet, antallet og persentilene for et trinn er de for trinnets egne forespørsler, og et trinn uten forespørsler har verken gjennomsnitt eller persentil. **Count** med **Gjør om til rate per sekund** viser forespørsler per sekund. En løpende sum inneholder ikke den laveste og den høyeste verdien i et trinn, så **Min** og **Max** leser dem fra bøttene som ble fylt i det, så presist som bøttene er.

Hver spørring tegner sitt eget diagram. For å tegne en spørring i samme diagram som den forrige slår du på **Legg over forrige spørring** i dens **Visningsinnstillinger**.

Et overlagt diagram leser den venstre verdiaksen i enheten til sin første spørring, og regner om en spørring i en annen enhet av samme slag til den, som megabyte i et diagram i gigabyte. En spørring i en enhet av et annet slag, som byte i et diagram i prosent, tegnes mot en ekstra verdiakse på høyre side av diagrammet, i sin egen enhet, og forklaringen under diagrammet sier hvilken akse hver serie tegnes mot. Bare et tredje slag enhet passer på ingen av aksene: den tegnes på sin egen skala, uten akse, og både diagrammet og bryteren sier det. Les verdiene i forklaringen og verktøytipset.

## Kombiner spørringer med en formel

:::steps
### Legg til spørringene

Klikk på **Legg til måling** for hver måling du trenger. De nye spørringene heter `b`, `c` og så videre.

### Legg til en formel

Klikk på **Legg til formel** og skriv **Formel** med variablene til spørringene, operatorene `+`, `-`, `*`, `/`, `%` og `^`, og parenteser. For en feilrate i prosent skriver du `$b / $a * 100`.
:::

En variabel kan skrives med eller uten `$`, med store eller små bokstaver. En formel som nevner en spørring du ikke har definert, sier fra i stedet for å tegne.

En spørring som teller det som skjedde, summen eller antallet av en teller eller et histogram, har ikke noe datapunkt i et trinn der ingenting skjedde, så en formel leser den som 0 der: `$b / $a * 100` tegner 0 i et trinn uten feil. En måler, et gjennomsnitt eller en persentil uten datapunkt er ukjent, og formelen utelater det trinnet. Den utelater også et trinn der ingen av spørringene har et datapunkt, og et som sluttet for mindre enn et minutt siden, der de siste datapunktene fortsatt kan være på vei.

En serie som en collector har markert som foreldet, fordi scrapen feilet eller serien er borte, har ikke noe datapunkt fra det øyeblikket til neste verdi. Et diagram viser et hull der, aldri en 0, og et gjennomsnitt, et minimum eller et antall for trinnet leser bare de faktiske verdiene.

## Utforsk rundt et diagram

Knappene over diagrammene jobber med tidsintervallet du ser på:

| Knapp | Hva den gjør |
| --- | --- |
| **Logger** | Åpner [Loggutforsker](/docs/telemetry/logs-explorer) for dette tidsintervallet og filtrene dine. |
| **Spor** | Åpner [Sporutforsker](/docs/telemetry/traces-explorer) for dette tidsintervallet og filtrene dine. |
| **Undersøke** | Åpner et sidepanel med loggene, sporene og unntakene fra dette tidsintervallet. |
| **Hendelser** | Markerer hendelsene og varslene fra dette tidsintervallet i diagrammene. |
| **Compare** | Tegner forrige periode som en stiplet linje i hvert diagram, så du ser hva som endret seg. |

Dra over et diagram for å zoome inn på et øyeblikk, og dobbeltklikk for å zoome ut igjen: se [Zoome inn på et tidsintervall](/docs/telemetry/charts-and-time-ranges).

## Bruk det du har vist i diagrammet

- **Handlinger → Opprett monitor fra denne visningen** åpner en ny målingsmonitor der disse spørringene og formlene allerede er fylt inn. Se [Målingsmonitor](/docs/monitor/metrics-monitor).
- **Handlinger → Legg til i dashbord** legger diagrammet til et dashbord du velger. Du trenger tillatelse til å redigere det dashbordet.
- **Kopier lenke** kopierer en lenke til nøyaktig denne visningen: spørringer, formler og tidsintervall.
- **Lagrede visninger** tar vare på visningen under et navn for alle i prosjektet. **Leser** har egne lagrede visninger for søket og filtrene sine. Lagrede visninger fungerer som i [Loggutforsker](/docs/telemetry/logs-explorer#lagre-en-visning).

## Innsikt i målinger

Fanen **Innsikt** teller målingene i et tidsintervall: **Aktive målinger**, **Rapporterende tjenester** og gjennomsnittet per tjeneste. Den deler målingene inn i kategorier og viser tjenestene som rapporterer dem. Når et tidsintervall inneholder for mye til å telles på én gang, beskriver fanen den nyeste delen og oppgir når den begynner.

## Forbedre målinger og legg til de som mangler med KI

Hver time går OneUptime gjennom målingene tjenestene dine sendte i siste time etter dem som registrerer for mange verdier, histogrammer der bøttene ikke passer, og travle tjenester som ikke sender noen målinger for forespørslene sine. Det den finner, registrerer den som KI-innsikt, med bevisene. Deretter undersøker OneUptime AI hvert funn og åpner en pull-forespørsel som retter det når retting er slått på. Ingenting flettes noen gang: teamet ditt gjennomgår hver pull-forespørsel.

Hver time leser OneUptime grundig opptil 10 av målingene som tjenestene dine sendte minst 1 000 datapunkter for, og registrerer fire typer funn:

| Funn | Når OneUptime registrerer det | Pull-forespørselen |
| --- | --- | --- |
| **Høy kardinalitet** | Et attributt koden setter på en av disse målingene, fikk 1 000 eller flere verdier i timen, for eksempel bruker-ID-er eller fullstendige URL-er, så hver verdi blir sin egen serie. Eller 50 eller flere av en tjenestes målingsnavn er ett navn med en annen ID i. | Slutter å registrere verdien på målingen, eller tar ID-ene ut av navnene. |
| **Feil histogrambøtter** | En av disse målingene er et histogram som registrerte 1 000 eller flere verdier, og 90 % eller flere av dem havnet i den minste bøtten eller over den største, eller det har ingen bøtter, så persentilene ikke kan skilles fra hverandre. | Gir histogrammet bøtter som passer til verdiene, eller retter enheten. |
| **Manglende målinger** | En tjeneste sendte 1 000 eller flere spans i timen og har aldri sendt en måling. | Legger til antall forespørsler, feilene og varigheten for de travleste operasjonene som målinger. |
| **Manglende forespørselsmålinger** | En tjeneste sendte 1 000 eller flere spans i timen, og også målinger, men har aldri sendt en forespørselsmåling for HTTP-forespørslene, RPC-kallene eller meldingene den håndterer, for eksempel `http.server.request.duration`. | Legger til disse forespørselsmålingene med OpenTelemetry-instrumenteringen for rammeverket den bruker. |

Har flere målinger så mange datapunkter, fortsetter de neste timene med dem det er lengst siden ble lest, og en måling som ennå ikke er lest, kommer først. Målinger med navn som bare skiller seg i en ID, leses som én. **Manglende målinger** og **Manglende forespørselsmålinger** registreres hver for opptil tre tjenester i timen, og de neste timene fortsetter med de andre.

Et funn lagrer aldri verdiene til et attributt: bare attributtets navn, hvor mange verdier det fikk og hvordan de ser ut.

### Slå det på

**Målinger → KI → Innstillinger** har to brytere: **Finn målingsproblemer og manglende målinger**, på som standard for alle prosjekter (skrivebeskyttet; endrer ingen kode), og **Forbedre målinger og legg til de som mangler med pull-forespørsler**, av til du slår den på. Når **Aktiver AI** er av, blir problemer i målingene dine fortsatt funnet, men OneUptime AI gjør ingenting med dem. For å åpne pull-forespørsler trenger OneUptime AI et kodelager koblet til i [Kode](/docs/ai/ai-agent): siden sier først hva som mangler. Koden i hvert kodelager endres på Runneren kodelageret velger i Kode.

OneUptime AI åpner selv høyst 5 pull-forespørsler per dag (UTC), for all telemetrien den retter samlet, én for hvert funn, og aldri flere enn et kodelagers grense for åpne KI-pull-forespørsler.

### KI-regler

Uten regler undersøker OneUptime AI hvert problem i målingene dine med en gang, og åpner en pull-forespørsel for hvert den kan rette mens retting er slått på. **AI-regler** under **Flere innstillinger** snevrer det inn, i tre trinn:

| Trinn | Hva det avgjør |
| --- | --- |
| **Treff** | Hvilke tjenester: de valgte, de med bestemte etiketter eller de der navnet passer til et mønster. |
| **Undersøke** | **Med en gang**, eller **Bare hvis fortsatt funnet etter en ventetid**: et problem som forsvinner i ventetiden, blir ikke undersøkt. |
| **Rettelse** | **Ikke rett**, **Spør før retting** eller **Rett uten å spørre**. Å spørre først overlater pull-forespørselen til en person: funnet tilbyr **Fiks med AI**. |

Under **Flere felt** velger en regel kodelagrene, MCP-serverne og LLM-leverandøren OneUptime AI kan bruke for den. Er ingenting valgt, kan den bruke alle, og prosjektets standard LLM-leverandør. Regelens **AI-kontekst** er [notater om det den samsvarer med](/docs/ai/ai-context#en-ai-regels-egne-notater), som OneUptime AI leser etter prosjektets.

### Se hva den gjorde

- **Målinger → KI → Innsikt** viser hva OneUptime fant, hvert funn med bevisene og **Åpne i Målinger**, som åpner målingen for tjenesten fra timen det ble funnet i. En tjeneste uten målinger, eller uten målinger for forespørslene sine, tilbyr i stedet **Åpne i Spor**: spansene målingene ville målt.
- **Målinger → KI → Aktivitet** viser hver undersøkelse og hver pull-forespørsel, nyeste først, med status for hver og hva hver undersøkelse fant. En pull-forespørsel sier hvordan oppgaven i Code står nå: en retting som ble bedt om på nytt med Prøv igjen etter at den mislyktes, står ikke lenger som mislykket og viser hvilken pull-forespørsel den åpnet.
- I Kode sier oppgaven at OneUptime startet den, med en lenke til funnet, og pull-forespørselen sier hvorfor den ble åpnet.

### Registrer forespørselsmålinger uten å endre kode

Et funn av typen **Manglende målinger** eller **Manglende forespørselsmålinger** tilbyr **Uten å endre kode** ved siden av **Fiks med AI**: OpenTelemetry Collector-en som sporene dine går gjennom, registrerer forespørselsmålingene fra dem. **Vis collector-trinnet** gir linjene du legger til, `spanmetrics` som exporter i traces-pipelinen og som receiver i metrics-pipelinen:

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

Start collectoren på nytt. Hver tjeneste med spor som går gjennom den, sender da `traces.span.metrics.calls` og `traces.span.metrics.duration` (i sekunder) for hver operasjon, span-type og status, og OneUptime finner ikke lenger problemet, så løs funnet. Connectoren teller hvert span collectoren mottar, også dem en sampler senere forkaster. En tjeneste som sender rett til OneUptime, trenger først en collector foran seg: se [Send gjennom en OpenTelemetry Collector](/docs/telemetry/open-telemetry#send-gjennom-en-opentelemetry-collector).

## Hva som skjer med målinger når de kommer inn

**Målinger → Innstillinger → Pipelineregler** endrer målinger når de kommer inn, før de lagres. Reglene kjører i rekkefølgen i listen, som du endrer ved å dra; en regel for én tjeneste kjører før reglene for alle tjenester.

| Regeltype | Hva den gjør |
| --- | --- |
| Filter (tillatelsesliste) | Beholder bare datapunktene som passer, og forkaster resten. |
| Forkast | Forkaster datapunktene som passer. |
| Gi måling nytt navn | Gir målingen et nytt navn. |
| Gi attributt nytt navn | Gir nøkkelen til et attributt nytt navn på datapunktene som passer. |
| Legg til attributt | Legger til et attributt på datapunktene som passer. |
| Fjern attributt | Fjerner et attributt, for eksempel ett med for mange verdier til å være nyttig. |
| Sladd attributt | Erstatter verdien til et attributt med en plassholder. |
| Eksempel | Beholder en prosentandel av datapunktene som passer. |

En regel virker på hvert datapunkt, eller bare på dem som filtrene dens treffer. Et filter sammenligner navnet til målingen eller ett attributt med en verdi eller et regulært uttrykk, eller spør med **Samsvarer med mønstertype** om det inneholder en e-postadresse, et kredittkortnummer, et personnummer, et telefonnummer, en IP-adresse, et postnummer eller en koordinat, funnet slik en rensingsregel for logger eller traces med den **Mønstertype** finner den, under attributtets nøkkel: et nasjonalt telefonnummer alene under `user.phone` er et slikt, og det samme gjelder en amerikansk ZIP-kode alene under `address.zip`. Et attributt som inneholder en liste eller et map, leses som JSON-teksten det er lagret som, av **Samsvarer med mønstertype** og av et regulært uttrykk, så et telefonnummer sendt som tall i `[{"system": "phone", "value": 2012345678}]` er et slikt. Regelen **Sladd attributt** som [Datasikkerhet](/docs/data-security/telemetry) lager for en IP-adresse, en e-postadresse, et kortnummer, et telefonnummer, et personnummer, et postnummer eller en nøyaktig posisjon i et attributt, bruker den. En regel av typen Forkast, Fjern attributt eller Sladd attributt, som skjuler data, ser også etter treff på det regulære uttrykket sitt i verdien slik Datasikkerhet leser den: med prosentkodingene dekodet, slik et skjema skriver spørrestrengen i en URL, med et plusstegn for hvert mellomrom, med sifrene i alle skrifter lest som ASCII-sifre, med tegnene og skilletegnene i full bredde i et nummer og de andre strekene mellom sifrene lest som ASCII-tegn og med bokstaver i full bredde lest som ASCII-tegn. De andre reglene ser etter treff i verdien slik den er skrevet.

**Målinger → Innstillinger → Opptaksregler** regner hvert minutt ut nye målinger fra andre målinger. Se [Opptaksregler for logger](/docs/telemetry/log-recording-rules) for hvordan opptaksregler fungerer. En regel leser et histogram, et eksponentielt histogram eller en summary etter de enkelte måleverdiene, slik et diagram over samme måling gjør: **Antall** er hvor mange måleverdier det var, **Gjennomsnitt** er summen av dem delt på antallet, og **Minimum** og **Maksimum** er den minste og den største av dem, så langt datapunktene oppgir dem. En regel som er opprettet via API-et, kan også registrere en persentil, `P50`, `P75`, `P90`, `P95` eller `P99`, som regnes ut fra bøttene eller fra kvantilene i en summary.

## Feilsøking

:::details Diagrammet til en teller bare stiger
Det er en kumulativ teller. Slå på **Gjør om til rate per sekund** i spørringens **Visningsinnstillinger**.
:::

:::details Listen sier at ingen målinger ble funnet
Tøm først søket og filterbrikkene dine. Er listen fortsatt tom, har ingen målinger nådd OneUptime ennå: sammenlign oppsettet ditt med **Oppsettveiledning**.
:::

:::details Målingene til en tjeneste mangler
Filtrer **Leser** etter den **Tjeneste** og utvid tidsintervallet. Mangler de fortsatt, kan rollens omfang utelate den tjenesten: se [Telemetri](/docs/permissions/index#telemetri).
:::

## Neste steg

:::cards
- [Målingsmonitor](/docs/monitor/metrics-monitor): Få varsel når en måling krysser en grense.
- [Opprette et dashbord](/docs/dashboards/authoring): Sett diagrammene dine side om side.
- [Søkesyntaks](/docs/telemetry/search-syntax): Hvert filter søkefeltet forstår.
:::
