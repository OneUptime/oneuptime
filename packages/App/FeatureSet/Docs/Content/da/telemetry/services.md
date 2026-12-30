# Tjenester

Tjenester viser de applikationer og microservices, du kører. OneUptime tilføjer en tjeneste, første gang dens telemetri ankommer, og samler derefter dens protokoller, spor, metrikker, undtagelser, hændelser og ejere på én side, så alle kan se, hvad en tjeneste gør, hvem der ejer den, og hvordan den har det. Se [Hvilken skal jeg bruge?](/docs/introduction/which-one#monitorgruppe-tjeneste-eller-etiket) for at vælge mellem en tjeneste, en monitorgruppe og en etiket.

:::cards
- [Sådan kommer en tjeneste ind i kataloget](#sådan-kommer-en-tjeneste-ind-i-kataloget): Dens `service.name`, ved dens første telemetri.
- [Find en tjeneste](#find-en-tjeneste): Listen, dens filtre og dens kolonner.
- [En tjenestes sider](#en-tjenestes-sider): Alt om én tjeneste.
- [Arkiver eller slet en tjeneste](#arkiver-eller-slet-en-tjeneste): Behold historikken, eller fjern den.
:::

## Sådan kommer en tjeneste ind i kataloget

Du behøver ikke at oprette tjenester. Hver batch af telemetri navngiver den tjeneste, der sendte den, i ressourceattributten `service.name`. OneUptime lægger batchen under tjenesten med det navn og opretter tjenesten, når projektet ikke har en endnu.

```mermaid title="Hvor en batch af telemetri havner"
flowchart TB
    batch["Telemetri med<br/>et service.name"] --> find{"En tjeneste med<br/>det navn?"}
    find -->|"Ja"| known["Lagt under<br/>den tjeneste"]
    find -->|"Nej"| create["Tjeneste oprettet,<br/>med det navn"]
    create --> rules["Etiket- og ejer-<br/>regler kører"]
    known --> update["Sidst set og<br/>detaljer opdateret"]
    rules --> update
```

- **Navnet er tjenestens identitet.** Store og små bogstaver betyder ikke noget i sammenligningen, så `Checkout-API` og `checkout-api` er én tjeneste. Et nyt `service.name` starter en ny tjeneste.
- **To tjenester har aldrig samme visningsnavn.** Når et nyt `service.name` allerede er en anden tjenestes **Visningsnavn**, vises den nye tjeneste med et tal bagefter, for eksempel `checkout-api (2)`. Dens telemetri er dens egen, og du kan omdøbe begge tjenester.
- **Containere navngiver sig selv.** Telemetri fra Docker- og Podman-agenterne navngiver en tjeneste efter dens container, når den ikke har et `service.name`.
- **En indtagelsesnøgle kan bestemme tjenesten.** OpenTelemetry-data, der sendes med en nøgle med et **Fastgjort tjenestenavn**, lægges under det navn, uanset hvad deres `service.name` siger. Se [Indtagelsesnøgler](/docs/telemetry/ingestion-keys#lås-en-browsernøgle-ned).
- **Browsere og telefoner er ikke tjenester.** Telemetri fra en browser eller en mobilapp, og alt, hvad der sendes med en Browser- eller Mobil-nøgle, hører i stedet til en [RUM-applikation](/docs/rum/applications).
- **Etiketter kan følge med telemetrien.** En ressourceattribut med navnet `oneuptime.label.<name>` giver tjenesten etiketten `<name>:<value>`, for eksempel `oneuptime.label.team=payments` for `team:payments`.

Hver gang der ankommer telemetri, rykker tjenestens **Sidst set** frem, og dens detaljer opdateres ud fra de ressourceattributter, der følger med:

| Detalje | Fra attributten |
| --- | --- |
| Tjenesteversion | `service.version` |
| Udrulningsmiljø | `deployment.environment.name` eller `deployment.environment` |
| Tjenestens navnerum | `service.namespace` |
| Kørselsmiljø | `process.runtime.name` og `process.runtime.version` |
| Teknologi | `telemetry.sdk.language` eller kørselsmiljøet |
| Cloud | `cloud.provider`, `cloud.platform`, `cloud.region` og `cloud.account.id` |

## Før du begynder

- **Telemetri, der ankommer** med et `service.name`. Se [OpenTelemetry](/docs/telemetry/open-telemetry): `OTEL_SERVICE_NAME` sætter det.
- **En rolle, der må læse tjenester.** Projektejer, Projektadministrator, Projektmedlem, Seer, Indstillingsadministrator, Indstillingsmedlem eller Indstillingsseer, eller en brugerdefineret rolle med tilladelsen Read Service. At oprette, ændre og slette tjenester kræver Projektejer, Projektadministrator, Projektmedlem, Indstillingsadministrator eller Indstillingsmedlem, eller de tilsvarende tjenestetilladelser.

## Find en tjeneste

Gå til **Produkter → Ressourcer → Tjenester**. **Alle tjenester** viser hver tjeneste med **Navn**, **Sundhed**, **Beskrivelse**, **Teknologi**, **Sidst set**, **Etiketter** og **Ejere**.

- Søg på navn eller beskrivelse, og filtrér på ejer eller etiket med bjælken over listen.
- Markér flere tjenester for at give dem alle etiketter eller ejere på én gang, eller for at arkivere dem.
- Klik på en tjeneste for at åbne dens sider.

For at tilføje en tjeneste, før dens telemetri ankommer, for eksempel for at angive dens ejere først, skal du klikke på **Opret Tjeneste** og angive dens **Navn** præcis som dens `service.name` bliver. Etiket- og ejerregler kører på den som på en opdaget tjeneste. Når den er gemt, åbner opsætningsvejledningen til OpenTelemetry med det navn i hvert kodeuddrag, og dens sidste trin, **Vent på forbindelse**, fortæller, hvornår tjenestens første data kommer ind.

## En tjenestes sider

En tjenestes sidemenu har seks sektioner:

| Sektion | Sider |
| --- | --- |
| **Grundlæggende** | **Oversigt**: forespørgsler, fejlrate og p95-latens fra dens spans, diagrammer, runtime-udrulninger, katalogmetadata og detaljer. **Anbefalinger**: færdige monitorer til tjenesten, valgt efter dens sprog. **Monitorer**: de monitorer, der overvåger denne tjeneste, hvor du kan tilknytte eksisterende monitorer eller oprette en ny, der allerede er tilknyttet her. **Afhængigheder**: opstrøms kaldende tjenester og nedstrøms tjenester, databaser og køer fundet ud fra telemetri. **SLOs**: de SLO'er, der måler dens anmodninger, hvor du kan oprette et, der allerede måler tjenesten. **Ejere**: de personer og teams, der har ansvaret for den. **Brugerdefinerede felter**: projektets egne brugerdefinerede metadatafelter på tjenesten. **Feed**: alt, hvad der er sket med den, fra hvordan den blev oprettet, til hver ændring siden. |
| **Telemetri** | Dens **Protokoller**, **Sikkerhedshændelser**, **Spor**, **Metrikker**, **Profiler**, **Undtagelser** og **Source maps**, allerede filtreret til denne tjeneste. |
| **Aktivitet** | De **Hændelser**, **Advarsler** og begivenheder under **Planlagt vedligeholdelse**, der berører den. |
| **Sikkerhed** | **Datasikkerhed**: de følsomme data, som tjenestens logs, traces og undtagelser indeholder, og hvad der skal rettes ([Følsomme data i telemetri](/docs/data-security/telemetry)). **Overholdelse**: hvordan de data står i forhold til hver ramme, med en kontakt, der slår en ramme eller et krav fra for denne tjeneste ([Overholdelse i Datasikkerhed](/docs/data-security/compliance#på-en-ressources-side)). Sektionen vises, når Datasikkerhed har scannet tjenestens telemetri, og er foldet sammen fra start. |
| **Udvikler** | **Terraform**, **Crossplane**, **API**, **CLI** og **AI-assistenter**: tjenesten styret fra kode. Sektionen er foldet sammen fra start. |
| **Avanceret** | **Indstillinger**, **Auditlogs** og **Slet tjeneste**. **Avanceret** er foldet sammen fra start: fold den ud først. |

Ved siden af navnet viser en tjenestes **Oversigt**, om dens telemetri kommer: **Modtager data**, mens der er kommet noget inden for de sidste 30 minutter, **Ingen nylige data**, så snart der ikke kommer mere, og **Venter på data** før dens første telemetri. En tjeneste, der kun sender spans, mens den behandler forespørgsler, viser **Ingen nylige data**, når ingen kalder den, så det alene er ikke en fejl.

Ejere betyder noget ud over siden: en rolle med omfanget Owned læser telemetrien for de tjenester, som du eller dine teams ejer. Se [Telemetri](/docs/permissions/index#telemetri).

En tjenestes **Oversigt** har et kort **Bruges af**: de monitorer, der overvåger tjenesten, og de SLOs, der måler dem. Når du arkiverer eller sletter tjenesten, på dens sider eller fra listen, siges de først. Det, du ikke må åbne, tælles, men nævnes ikke.

## Skift en tjeneste

:::steps
### Åbn dens indstillinger

Åbn tjenesten, fold **Avanceret** ud i dens sidemenu, og klik på **Indstillinger**.

### Omdøb eller beskriv den

Klik på **Rediger detaljer** under **Tjenestedetaljer** for at ændre dens **Visningsnavn**, **Beskrivelse**, **Tjenestenavn (service.name)** eller **Etiketter**. Telemetri matches efter **Tjenestenavn (service.name)**, så det er sikkert at omdøbe visningsnavnet og beholde eksisterende telemetri knyttet til den samme tjeneste.

### Vælg dens farve og teknologistak

Klik på **Rediger indstillinger** under **Tjenesteindstillinger**. **Tjenestefarve** markerer tjenesten i diagrammer og lister; en ny tjeneste får sin egen. **Teknologistak** er valgfri: lad den stå tom for at vise det sprog, der er registreret ud fra dens telemetri.

### Angiv driftsmetadata

Klik på **Rediger driftsmetadata** under **Driftsmetadata** for at angive tjenestens **Tjenesteniveau**, **Livscyklus**, **Standard vagtpolitik**, **Arkiv-URL** og **Primær driftsvejlednings-URL**.
:::

Den samme side rummer tjenestens opbevaring, sammenklappet under **Yderligere indstillinger**. Kortene **Opbevaring af telemetridata** og **Opbevaring efter telemetritype** gemmer dens telemetri længere eller kortere end projektets standardopbevaring. De er en del af [Enterprise Edition](/docs/self-hosted/enterprise) og af Scale-planen på OneUptime Cloud; uden dem viser siden, hvad de tilføjer, og tjenesten beholder projektets opbevaring.

## Giv etiketter og ejere automatisk

Regler giver nye tjenester deres etiketter og ejere, når de oprettes, opdagede tjenester medregnet. Du finder dem under **Tjenester → Indstillinger → Ejerregler** og **Tjenester → Indstillinger → Etiketregler**; **Indstillinger** er foldet sammen fra start i sidemenuen. Se [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules).

## Arkiver eller slet en tjeneste

Arkiver en tjeneste, du ikke længere holder øje med, men hvis historik du vil beholde. En arkiveret tjeneste er skjult i **Alle tjenester**, men den bliver ved med at indsamle telemetri. Arkiver den fra dens side **Indstillinger**, eller markér flere i listen. For at hente en tilbage skal du åbne **Tjenester → Avanceret → Arkiveret**.

> [!WARNING]
> Når du sletter en tjeneste, slettes også dens source maps samt de metrik-pipelineregler og LLM-omkostningsbudgetter, der er sat for den. Hvis OneUptime stadig modtager dens telemetri, oprettes tjenesten igen, uden de etiketter, ejere og indstillinger, du gav den. [Scrub-reglerne](/docs/telemetry/drop-filters-and-scrub-rules#rens-følsomme-data) for den bliver og renser den telemetri som før. Arkiver den i stedet for at tage den af listen og beholde alt.

## Fejlfinding

:::details En tjeneste vises to gange
To værdier af `service.name` nåede OneUptime, for eksempel fra to versioner af din opsætning eller efter en omdøbning i kun den ene ende. Telemetri matches på navn: sørg for, at hver instans rapporterer det samme `service.name`, og arkiver eller slet derefter den tjeneste, du ikke længere har brug for.
:::

:::details Min tjeneste er ikke i kataloget
Kontrollér, at dens telemetri har et `service.name`. Telemetri fra en browser eller en mobilapp går i stedet til Real User Monitoring, og en vært eller klynge uden tjenestenavn lægges under den vært eller klynge.
:::

:::details Sidst set halter bagefter
**Sidst set** opdateres omtrent én gang i minuttet, ikke ved hver batch, så den kan halte omkring et minut efter den levende telemetri.
:::

:::details En tjeneste viser "Ingen nylige data"
Der er ikke kommet noget fra den inden for de sidste 30 minutter. Det er forventeligt for en tjeneste, der kun sender telemetri, mens den behandler forespørgsler, når ingen kalder den. Hvis den burde behandle forespørgsler, så tjek, at den kører, at dens OpenTelemetry-exporter kan nå OneUptime, og at den stadig rapporterer det samme `service.name`: et nyt navn starter en ny tjeneste.
:::

## Næste skridt

:::cards
- [Protokoludforsker](/docs/telemetry/logs-explorer): Søg i en tjenestes protokoller.
- [Sporudforsker](/docs/telemetry/traces-explorer): Følg dens forespørgsler.
- [Undtagelser](/docs/telemetry/exceptions): Gennemgå de fejl, den kaster.
- [Etiket- og ejerregler](/docs/configuration/label-and-owner-rules): Giv nye tjenester etiketter og ejere.
:::
