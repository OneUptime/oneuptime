# OneUptime AI og API-et

OneUptime AI kjenner dataene dine: den undersøker et datavarsel ut fra tabellens skrivere, kjøringer og opphav, svarer på om en tabell er fersk og hva den er bygget fra uansett hvor du spør, og skriver en sjekk ut fra en regel formulert i én setning. Alt Dataobserverbarhet viser, er også tilgjengelig for dine egne verktøy, gjennom endepunktene, målingene og MCP-serveren.

## OneUptime AI

- **Undersøkelser av datavarsler.** Når OneUptime AI undersøker et varsel på en tabell, en pipeline eller en database, starter den fra det som ligger nærmest: tabellens aktualitet og åpne varsler, varselet det er en følge av, kjøringene av pipelinene som skriver til den siden dagen før (en mislykket kjøring med feilen, eller kjøringen som aldri kom), tjenestene som skriver til den, med de mislykkede skrivingene, utrullingene og andre endringer deres, opphavet dens (tabellene den er bygget fra og tabellene som er bygget fra den, de med et problem først, hvor i det varselet det er en følge av ligger, og hvilke tabeller varslene det utløste ligger på), og kolonnene som endret seg. For et varsel fra en kontroll av én kolonne følger den også den kolonnen gjennom opphavet: kolonnene oppstrøms som den er bygget fra, og kolonnene nedstrøms som er bygget fra den, tabell for tabell, slik kildene til opphavet navngir dem. Den navngir kjøringen, utrullingen eller oppstrømstabellen bak varselet. Alle som kan se varselet, leser rapporten, så den leser bare det alle kan lese: der en rolle bare leser tabeller eller pipelines etter **Eiere** eller **Etiketter**, ingen som disse skiller ut, utenom varselets egen tabell eller pipeline. Den navngir eller teller aldri noen andre, verken i det den starter fra eller i det den spør om underveis. Se [AI SRE](/docs/ai/ai-sre).
- **Er denne tabellen fersk?** Spør i [Spør AI](/docs/ai/ask-ai), Slack eller Microsoft Teams: «er orders-tabellen fersk?». Svaret gir tabellens aktualitet målt mot dens egen rytme, når den sist ble endret, de åpne varslene, skrivernes siste kjøringer og dataproduktene den er en del av. Et navn som flere databaser deler, besvares for hver av dem, så ingen får høre at feil tabell er fersk.
- **Hva er denne tabellen bygget fra?** Spør «hva mater revenue-tabellen?» eller «hva går i stykker hvis raw.orders slutter å laste?». Svaret følger tabellens opphav tre trinn i hver retning, eller opptil fem når du ber om det, og setter det som er galt først: oppstrøms- og nedstrømstabellene som er forsinket, slettet, har åpne varsler eller der pipelinen feilet på siste kjøring, de nærmeste først, hver med hvor mange trinn unna den er og tabellene imellom. Deretter kommer resten, pipelinene som laster kildene dens utenfra det OneUptime overvåker, og BI-dashbordene som er bygget på den. Åpne varsler telles, nevnes aldri ved navn, og bare de personen som spør, har lov til å se. Tabellene lenger unna enn det forteller om, teller det hver én gang, uansett hvor mange av de nevnte tabellene de ligger ved siden av. Åpnet på siden til en tabell vet Spør AI hvilken tabell «denne tabellen» er, og spør om akkurat den, også når flere databaser har en tabell med det navnet. Som enhver visning av opphav forteller det bare om tabellene og pipelinene den som spør, kan lese.
- **En sjekk ut fra en setning.** I fanen **Sjekker** for en tabell gjør **Skriv en sjekk fra en setning** en regel om til en sjekk med egendefinert SQL i databasemotorens SQL. Se [Kontroller og avstemminger](/docs/data-observability/checks).

- **Langsom drift.** Når radene i en tabell, eller verdien til en sjekk, flytter seg med en femtedel eller mer på en uke, for langsomt til at noe varsel utløses, havner det i AI Insights som et «se her». Det varsler ingen.
- **Utdaterte data bak AI-apper.** En tjeneste som både kaller en modell og leser en tabell, er tabellens AI-forbruker. Når en slik tabell blir forsinket, sier siden **Samtaler** i AI-produktet fra om det: en app som svarer ut fra gamle data viser ingenting galt i sine egne traces.

Hver av disse krever at OneUptime AI er slått på for prosjektet, og handler med tillatelsene til den som spør.

## AI-agenter og MCP-serveren

AI-agenter bør sjekke at dataene er ferske før de bruker dem, og hva som er bygget fra en tabell før de endrer den. [MCP-serveren](/docs/ai/mcp-server) har skrivebeskyttede verktøy for begge deler:

| Verktøy | Hva det svarer på |
| --- | --- |
| `get_data_table_freshness` | Om en overvåket tabell er fersk, når den sist ble endret, de åpne varslene, skrivernes siste kjøringer og dataproduktene. Oppgi `table` som `schema.table`, bare tabellnavnet eller ID-en |
| `get_data_table_lineage` | Hva en overvåket tabell er bygget fra og hva som er bygget fra den, tre trinn i hver retning eller opptil fem: tabellene med et problem først, de nærmeste først, så resten, pipelinene som laster kildene dens utenfra, og BI-dashbordene som er bygget på den. Oppgi `table` som for aktualiteten, og `depth` fra 1 til 5 |

Begge fungerer med en skrivebeskyttet innlogging, og svarer som personen eller API-nøkkelen som logget inn.

## Endepunkter

| Endepunkt | Hva det er for | Signert med |
| --- | --- | --- |
| `POST /telemetry/openlineage/api/v1/lineage` | OpenLineage-hendelser fra Airflow, Dagster, Spark, dbt eller Flink | En inntaksnøkkel for telemetri |
| `POST /telemetry/dbt/v1/artifacts` | `manifest` og `run_results` fra en dbt-bygging | En inntaksnøkkel for telemetri |
| `POST /telemetry/fivetran/v1/webhook/<ingestion key ID>` | Synkroniseringswebhookene fra Fivetran | Inntaksnøkkelen, som signeringshemmeligheten til Fivetran |
| `POST /telemetry/airbyte/v1/webhook/<ingestion key>` | Synkroniseringswebhookene fra Airbyte | Inntaksnøkkelen i URL-en |
| `POST /api/data-observability/tables/freshness` | Aktualiteten til en tabell, slik MCP-verktøyet svarer, med `{ "table": "public.orders" }` | En API-nøkkel |
| `POST /api/data-observability/tables/lineage` | Opphavet til en tabell noen trinn i hver retning, med hvordan hver tabell står nå, slik fanen **Opphav** tegner det, med `{ "dataAssetId": "<table ID>", "depth": 3 }`, og med `"withColumns": true` kolonnene hver pil bærer | En API-nøkkel |
| `POST /api/data-observability/tables/lineage/answer` | Opphavet til en tabell fortalt med ord, tabellene med et problem først, slik MCP-verktøyet svarer, med `{ "table": "public.orders", "depth": 3 }` | En API-nøkkel |
| `POST /api/data-observability/pipelines/lineage` | Tabellene en pipeline leser og skriver, med hvordan hver tabell står nå, slik siden dens tegner dem, med `{ "dataPipelineId": "<pipeline ID>", "depth": 1 }`, og `"withColumns": true` for kolonnene kjøringene flyttet | En API-nøkkel |
| `POST /api/data-observability/circuit-breaker` | Om en pipeline bør kjøre, ut fra tabellene den leser: `go`, eller `stop` med hver kontroll som feiler og hver sen tabell, med `{ "pipeline": "airflow://prod/orders_daily" }` eller `{ "tables": ["public.orders"] }`, og `"failWithStatusCode": true` for å svare på et stopp med HTTP 412 | En API-nøkkel |
| `POST /api/data-observability/pipelines/<pipeline ID>/circuit-breaker` | Hvordan circuit breakeren til en pipeline står, slik siden **Circuit breaker** viser den: når den sist ble spurt, og siden når og hvorfor den har stoppet pipelinen | En API-nøkkel |
| `POST /api/data-observability/alerts/<alert ID>/lineage` | Opphavet til et datavarsel, slik siden dets tegner det, med veien til varselet som forårsaket det, og til varslene det forårsaket, og for et varsel fra en kontroll av én kolonne dets `column` og kolonnene hver pil fører | En API-nøkkel |
| `POST /api/data-observability/lineage/expand` | De neste tabellene et kort i et opphavsdiagram ikke tegner, slik et valg av tallet tegner dem: kortet som `nodeId` med sin `side`, og det som er tegnet som `focusNodeId`, `tables` og `dataDashboardIds` | En API-nøkkel |
| `POST /api/data-observability/lineage/map` | Prosjektets opphavskart, slik siden **Opphavskart** tegner det: tjenestene, tabellene, pipelines og dashbordene som skriver og leser dataene dine, Power BI-datasettene og datakildene bak en rapport som ikke bygger på noen overvåket tabell, og pilene mellom dem, de sist sette først; send `{ "dataStoreId": "<database ID>" }` eller `{ "search": "orders" }` for å begynne med én database eller et søk i hele prosjektet; og hvert BI-verktøy som har dashbord som ikke bygger på noen overvåket tabell, med årsaken (`biToolsOffTables`) | En API-nøkkel |
| `POST /api/data-observability/checks/apply` | Få prosjektets sjekker til å samsvare med en fil, slik `oneuptime data-checks apply` gjør, med `{ "manifest": "...", "isDryRun": true, "shouldPrune": false }` | En API-nøkkel |
| `GET /api/data-observability/data-products/<data product ID>/badge?token=<badge token>` | «data as of»-merket til et dataprodukt | Merkets eget token |

Tabeller, sjekker, avstemminger, pipelines, dataprodukter, BI-tilkoblinger og datavarehusjobber er også vanlige ressurser i [API-et](/docs/api-reference/api-reference), som leses og endres med en API-nøkkel som har de tilsvarende tillatelsene, og i MCP-serveren og arbeidsflytene. Når en sjekk, en avstemming eller et dataprodukt lagres der, opprettes også det som hører til, som når det lagres i dashbordet: en monitor, de to sjekkene til en avstemming, SLO-en til et dataprodukt, med tillatelsene til den som lagrer. En Power BI-tilkobling med **Alert on Failed Refreshes** slått på får monitoren sin på samme måte. Kan noe av det ikke opprettes, lagres posten likevel: svaret har årsaken i headeren `X-OneUptime-Write-Warning`, og en arbeidsflyt skriver den i loggen sin.

## Arbeidsflyter

**Datasjekk**, **Pipeline**, **Dataprodukt** og **Avstemming** er utløsere for arbeidsflyter, hver med **Ved oppretting**, **Ved oppdatering**, **Ved oppretting eller oppdatering** og **Ved sletting**. Velg dem i panelet **Legg til utløser**, under **OneUptime-ressurser**.

- **Datasjekk → Ved oppdatering**, med **Helse** under **Felt som overvåkes**, kjører når en sjekk begynner å feile, ikke lenger kan kjøre eller består igjen.
- **Pipeline → Ved oppdatering**, med **Tilstand for siste kjøring** under **Felt som overvåkes**, kjører når en kjøring starter, og når den slutter. Overvåk **Circuit breaker stoppet** for å få vite at circuit breakeren har stoppet pipelinen, eller lar den kjøre igjen.
- **Dataprodukt → Ved oppdatering**, med **Status** under **Felt som overvåkes**, kjører når et dataprodukt er for sent ute, eller er i rute igjen.
- **Avstemming → Ved oppdatering**, med **Status** under **Felt som overvåkes**, kjører når to tabeller glir fra hverandre, eller stemmer overens igjen.

OneUptime ser på dataene dine om og om igjen. Det som endres ved hver kjøring, starter bare en arbeidsflyt som overvåker akkurat det feltet: når en sjekk sist kjørte, hva den leste og hvordan det gikk, tilstanden, antallet, tidspunktene og varigheten til kjøringene av en pipeline, hvor gamle dataene i et dataprodukt er og når det sist ble kontrollert, og verdiene en avstemming sammenlignet. En arbeidsflyt uten **Felt som overvåkes** kjører for alle andre endringer, og når en kjøring av en pipeline feiler etter en som ble fullført, eller fullføres etter en som feilet.

Se [Utløsere for arbeidsflyter](/docs/workflows/triggers) for feltene hver utløser sender videre.

## Målinger

Hvert tall Dataobserverbarhet tar vare på, er en måling du kan lage grafer av, legge på et dashbord eller varsle på: `oneuptime.data.table.*` for hver tabell, `oneuptime.data.check.value` for hver sjekk, `oneuptime.data.reconciliation.*` for hver avstemming, `oneuptime.data.pipeline.*` for hver pipeline og `oneuptime.data.product.*` for hvert dataprodukt. De er OneUptimes egne driftsdata og faktureres ikke som telemetri.

## Neste steg

:::cards
- [MCP-server](/docs/ai/mcp-server): Koble en AI-agent til OneUptime.
- [Dataobserverbarhet](/docs/data-observability/index): Tilbake til oversikten.
:::
