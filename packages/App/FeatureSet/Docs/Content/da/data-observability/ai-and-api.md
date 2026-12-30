# OneUptime AI og API'et

OneUptime AI kender dine data: den undersøger en dataadvarsel ud fra tabellens skrivere, kørsler og afstamning, svarer på, om en tabel er opdateret, og hvad den er bygget af, hvor end spørgsmålet stilles, og skriver et tjek ud fra en regel, der er formuleret i en sætning. Alt, hvad Dataobservabilitet viser, er også tilgængeligt for dine egne værktøjer, via dens endpoints, dens metrikker og MCP-serveren.

## OneUptime AI

- **Undersøgelser af dataadvarsler.** Når OneUptime AI undersøger en advarsel på en tabel, en pipeline eller en database, tager den udgangspunkt i det, der ligger lige ved siden af: tabellens aktualitet og åbne advarsler, den advarsel, den er en følge af, kørslerne af de pipelines, der skriver til den, siden dagen før (en mislykket kørsel med dens fejl, eller den kørsel, der aldrig kom), de tjenester, der skriver til den, med deres mislykkede skrivninger, udrulninger og andre ændringer, og dens afstamning (de tabeller, den er bygget af, og de tabeller, der er bygget af den, dem med et problem først, hvor i den den advarsel, den er en følge af, ligger, og hvilke tabeller de advarsler, den har udløst, ligger på), og de kolonner, der er ændret. For en advarsel fra en kontrol af én kolonne følger den også den kolonne gennem afstamningen: de kolonner opstrøms, den er bygget af, og de kolonner nedstrøms, der er bygget af den, tabel for tabel, som afstamningens kilder navngiver dem. Den udpeger den kørsel, udrulning eller opstrøms tabel, der ligger bag advarslen. Alle, der må se advarslen, læser dens rapport, så den læser kun det, de alle må læse: hvor en rolle kun læser tabeller eller pipelines ud fra **Ejere** eller **Etiketter**, ingen af dem, som disse sætter til side, ud over advarslens egen tabel eller pipeline. Den nævner eller tæller aldrig andre, hverken i det, den tager udgangspunkt i, eller i det, den spørger om undervejs. Se [AI SRE](/docs/ai/ai-sre).
- **Er denne tabel opdateret?** Spørg i [Spørg AI](/docs/ai/ask-ai), Slack eller Microsoft Teams: "er tabellen orders opdateret?". Svaret giver tabellens aktualitet ud fra dens egen rytme, hvornår den sidst blev ændret, dens åbne advarsler, dens skriveres seneste kørsler og de dataprodukter, den indgår i. Et navn, som flere databaser deler, besvares for hver af dem, så ingen får at vide, at den forkerte tabel er opdateret.
- **Hvad er denne tabel bygget af?** Spørg "hvad fodrer tabellen revenue?" eller "hvad går i stykker, hvis raw.orders holder op med at blive indlæst?". Svaret følger tabellens afstamning tre trin i hver retning, eller op til fem, når der bedes om det, og sætter det, der er galt, først: de opstrøms og nedstrøms tabeller, der er forsinkede, slettede, har åbne advarsler, eller hvis pipeline fejlede ved sin seneste kørsel, de nærmeste først, hver med hvor mange trin væk den er, og tabellerne imellem. Derefter kommer resten, de pipelines, der indlæser dens kilder udefra det, OneUptime overvåger, og de BI-dashboards, der er bygget på den. Åbne advarsler tælles, nævnes aldrig ved navn, og kun dem, den person, der spørger, må se. Tabellerne længere væk, end det fortæller om, tæller det hver én gang, uanset hvor mange af de nævnte tabeller de ligger ved siden af. Åbnet på en tabels side ved Spørg AI, hvilken tabel "denne tabel" er, og spørger om netop den, også når flere databaser har en tabel med det navn. Som enhver visning af afstamning fortæller det kun om de tabeller og pipelines, den, der spørger, må læse.
- **Et tjek ud fra en sætning.** På en tabels fane **Tjek** gør **Skriv et tjek ud fra en sætning** en regel til et tjek med brugerdefineret SQL i din motors SQL. Se [Kontroller og afstemninger](/docs/data-observability/checks).

- **Langsom drift.** En tabels rækker eller et tjeks værdi, der flytter sig med en femtedel eller mere på en uge, for langsomt til nogen advarsel, kommer til AI Insights som et kig-her. Den alarmerer ingen.
- **Forældede data bag AI-apps.** En tjeneste, der både kalder en model og læser en tabel, er tabellens AI-forbruger. Når sådan en tabel bliver forsinket, siger AI-produktets side **Samtaler** det: en app, der svarer ud fra gamle data, viser intet galt i sine egne spor.

Hver af disse kræver, at OneUptime AI er slået til for projektet, og handler med tilladelserne hos den person, der spørger.

## AI-agenter og MCP-serveren

AI-agenter bør tjekke, at data er opdaterede, før de bruger dem, og hvad der er bygget af en tabel, før de ændrer den. [MCP-serveren](/docs/ai/mcp-server) har skrivebeskyttede værktøjer til begge dele:

| Værktøj | Hvad det svarer på |
| --- | --- |
| `get_data_table_freshness` | Om en overvåget tabel er opdateret, hvornår den sidst blev ændret, dens åbne advarsler, dens skriveres seneste kørsler og dens dataprodukter. Angiv `table` som `schema.table`, tabellens navn alene eller dens ID |
| `get_data_table_lineage` | Hvad en overvåget tabel er bygget af, og hvad der er bygget af den, tre trin i hver retning eller op til fem: tabellerne med et problem først, de nærmeste først, så resten, de pipelines, der indlæser dens kilder udefra, og de BI-dashboards, der er bygget på den. Angiv `table` som for dens aktualitet, og `depth` fra 1 til 5 |

De virker begge med et skrivebeskyttet login og svarer som den person eller API-nøgle, der loggede ind.

## Endpoints

| Endpoint | Hvad det bruges til | Signeret med |
| --- | --- | --- |
| `POST /telemetry/openlineage/api/v1/lineage` | OpenLineage-hændelser fra Airflow, Dagster, Spark, dbt eller Flink | En indtagelsesnøgle til telemetri |
| `POST /telemetry/dbt/v1/artifacts` | Et dbt-builds `manifest` og `run_results` | En indtagelsesnøgle til telemetri |
| `POST /telemetry/fivetran/v1/webhook/<ingestion key ID>` | Fivetrans synkroniseringswebhooks | Indtagelsesnøglen som Fivetrans signeringshemmelighed |
| `POST /telemetry/airbyte/v1/webhook/<ingestion key>` | Airbytes synkroniseringswebhooks | Indtagelsesnøglen i URL'en |
| `POST /api/data-observability/tables/freshness` | En tabels aktualitet, som MCP-værktøjet besvarer den, med `{ "table": "public.orders" }` | En API-nøgle |
| `POST /api/data-observability/tables/lineage` | En tabels afstamning nogle trin i hver retning, med hvordan hver tabel står nu, som dens fane **Afstamning** tegner den, med `{ "dataAssetId": "<table ID>", "depth": 3 }`, og med `"withColumns": true` de kolonner, hver pil bærer | En API-nøgle |
| `POST /api/data-observability/tables/lineage/answer` | En tabels afstamning fortalt i ord, tabellerne med et problem først, som MCP-værktøjet svarer, med `{ "table": "public.orders", "depth": 3 }` | En API-nøgle |
| `POST /api/data-observability/pipelines/lineage` | De tabeller, en pipeline læser og skriver, med hvordan hver tabel står nu, som dens side tegner dem, med `{ "dataPipelineId": "<pipeline ID>", "depth": 1 }`, og `"withColumns": true` for de kolonner, dens kørsler flyttede | En API-nøgle |
| `POST /api/data-observability/circuit-breaker` | Om en pipeline bør køre ud fra de tabeller, den læser: `go`, eller `stop` med hver kontrol, der fejler, og hver forsinket tabel, med `{ "pipeline": "airflow://prod/orders_daily" }` eller `{ "tables": ["public.orders"] }`, og `"failWithStatusCode": true` for at svare på et stop med HTTP 412 | En API-nøgle |
| `POST /api/data-observability/pipelines/<pipeline ID>/circuit-breaker` | Hvordan en pipelines circuit breaker står, som dens side **Circuit breaker** viser det: hvornår den sidst blev spurgt, og siden hvornår og hvorfor den har stoppet pipelinen | En API-nøgle |
| `POST /api/data-observability/alerts/<alert ID>/lineage` | En dataadvarsels afstamning, som dens side tegner den, med vejen til den advarsel, der forårsagede den, og til de advarsler, den forårsagede, og for en advarsel fra en kontrol af én kolonne dens `column` og de kolonner, hver pil fører | En API-nøgle |
| `POST /api/data-observability/lineage/expand` | De næste tabeller, et kort i et afstamningsdiagram ikke tegner, sådan som et valg af dets tal tegner dem: kortet som `nodeId` med dets `side`, og det tegnede som `focusNodeId`, `tables` og `dataDashboardIds` | En API-nøgle |
| `POST /api/data-observability/lineage/map` | Projektets afstamningskort, som siden **Afstamningskort** tegner det: de tjenester, tabeller, pipelines og dashboards, der skriver og læser dine data, Power BI-datasættene og datakilderne bag en rapport, der ikke bygger på nogen overvåget tabel, og pilene imellem dem, de senest sete først; send `{ "dataStoreId": "<database ID>" }` eller `{ "search": "orders" }` for at begynde med én database eller en søgning i hele projektet; og hvert BI-værktøj, hvis dashboards ikke bygger på nogen overvåget tabel, med årsagen (`biToolsOffTables`) | En API-nøgle |
| `POST /api/data-observability/checks/apply` | Få projektets tjek til at matche en fil, som `oneuptime data-checks apply` gør, med `{ "manifest": "...", "isDryRun": true, "shouldPrune": false }` | En API-nøgle |
| `GET /api/data-observability/data-products/<data product ID>/badge?token=<badge token>` | Et dataprodukts "data as of"-badge | Badgets eget token |

Tabeller, tjek, afstemninger, pipelines, dataprodukter, BI-forbindelser og warehouse-jobs er også almindelige ressourcer i [API'et](/docs/api-reference/api-reference), som læses og ændres med en API-nøgle, der har de tilsvarende tilladelser, og i MCP-serveren og arbejdsgange. Når et tjek, en afstemning eller et dataprodukt gemmes dér, oprettes også det, der hører til, som når det gemmes i dashboardet: en monitor, en afstemnings to tjek, et dataprodukts SLO, med tilladelserne hos den, der gemmer. En Power BI-forbindelse med **Alert on Failed Refreshes** slået til får sin monitor på samme måde. Kan noget af det ikke oprettes, gemmes posten alligevel: svaret har årsagen i headeren `X-OneUptime-Write-Warning`, og en arbejdsgang skriver den i sin log.

## Arbejdsgange

**Datakontrol**, **Pipeline**, **Dataprodukt** og **Afstemning** er arbejdsgangsudløsere, hver med **Ved oprettelse**, **Ved opdatering**, **Ved oprettelse eller opdatering** og **Ved sletning**. Vælg dem i panelet **Tilføj udløser** under **OneUptime-ressourcer**.

- **Datakontrol → Ved opdatering**, med **Sundhed** under **Felter, der holdes øje med**, kører, når et tjek begynder at fejle, ikke længere kan køre eller bestås igen.
- **Pipeline → Ved opdatering**, med **Tilstand for seneste kørsel** under **Felter, der holdes øje med**, kører, når en kørsel starter, og når den slutter. Hold øje med **Circuit breaker stoppet** for at få at vide, at circuit breakeren har stoppet pipelinen, eller at den lader den køre igen.
- **Dataprodukt → Ved opdatering**, med **Status** under **Felter, der holdes øje med**, kører, når et dataprodukt er forsinket eller til tiden igen.
- **Afstemning → Ved opdatering**, med **Status** under **Felter, der holdes øje med**, kører, når to tabeller glider fra hinanden eller stemmer overens igen.

OneUptime ser på dine data igen og igen. Det, der ændres ved hver kørsel, starter kun en arbejdsgang, der holder øje med netop det felt: hvornår et tjek sidst kørte, hvad det læste, og hvordan det gik, tilstanden, antallet, tidspunkterne og varigheden af en pipelines kørsler, hvor gamle et dataprodukts data er, og hvornår det sidst blev kontrolleret, og de værdier, som en afstemning sammenlignede. En arbejdsgang uden **Felter, der holdes øje med** kører ved alle andre ændringer, og når en pipelines kørsel fejler efter en, der blev gennemført, eller gennemføres efter en, der fejlede.

Se [Arbejdsgangsudløsere](/docs/workflows/triggers) for de felter, hver udløser sender videre.

## Metrikker

Hvert tal, Dataobservabilitet gemmer, er en metrik, du kan vise i en graf, sætte på et dashboard eller advare på: `oneuptime.data.table.*` for hver tabel, `oneuptime.data.check.value` for hvert tjek, `oneuptime.data.reconciliation.*` for hver afstemning, `oneuptime.data.pipeline.*` for hver pipeline og `oneuptime.data.product.*` for hvert dataprodukt. De er OneUptimes egne driftsdata og faktureres ikke som telemetri.

## Næste trin

:::cards
- [MCP-server](/docs/ai/mcp-server): Forbind en AI-agent til OneUptime.
- [Dataobservabilitet](/docs/data-observability/index): Tilbage til oversigten.
:::
