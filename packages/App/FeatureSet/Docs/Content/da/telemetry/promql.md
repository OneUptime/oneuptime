# Forespørg metrikker med PromQL

PromQL er Prometheus' forespørgselssprog og det sprog, som de fleste, der laver diagrammer over metrikker, allerede kender. OneUptime læser dit projekts metrikker med det: på fanen **PromQL** under Metrikker og gennem et Prometheus-kompatibelt API, som Grafana eller ethvert værktøj med en Prometheus-datakilde kan pege på.

:::cards
- [Skriv en forespørgsel](#skriv-en-forespørgsel): Kør PromQL på siden Metrikker, og se en graf eller en tabel.
- [Sådan navngives metrikker](#sådan-navngives-metrikker): Sådan læses OpenTelemetry-navne og -attributter i PromQL.
- [Forbind Grafana](#forbind-grafana): Tilføj OneUptime som en Prometheus-datakilde.
- [Grænser](#grænser): Hvad en forespørgsel må læse, og hvor længe.
:::

## Sådan virker det

Fanen PromQL og Grafana bruger det samme API. OneUptime kontrollerer, at kalderen må læse projektets metrikker, læser kun de tjenester, kalderen må læse, og evaluerer forespørgslen, som Prometheus gør.

```mermaid title="Fra en PromQL-forespørgsel til dine metrikker og tilbage"
flowchart TB
    T["Fanen PromQL,<br/>Grafana eller curl"] --> A["/api/prometheus:<br/>tjekker, hvem der spørger"]
    A --> E["Evaluerer forespørgslen,<br/>som Prometheus gør"]
    E --> M["Læser projektets<br/>metrikker, kun fra de<br/>tjenester, kalderen<br/>må læse"]
    M --> R["Svarer i<br/>Prometheus-formatet"]
```

## Før du begynder

- **Metrikker, der ankommer.** Send dem med [OpenTelemetry](/docs/telemetry/open-telemetry) eller fra en agent som [OpenTelemetry-collectoren til værter](/docs/telemetry/host-otel-collector).
- **En rolle, der må læse metrikker.** Projektejer, Projektadministrator, Projektmedlem, Seer, Telemetriadministrator, Telemetrimedlem eller Telemetriseer, eller en brugerdefineret rolle med tilladelsen Read Metrics. En rolle, der er begrænset til bestemte tjenester, læser kun deres metrikker.
- **Til Grafana eller et script: en API-nøgle til projektet** med en af disse roller eller tilladelsen Read Metrics. Se [Opret en API-nøgle](/docs/api-reference/api-reference#opret-en-api-nøgle). På OneUptime Cloud kræver API-nøgler abonnementet **Growth**.

## Skriv en forespørgsel

:::steps
### Åbn PromQL

Åbn **Metrikker**, og klik på fanen **PromQL**.

### Skriv forespørgslen

Skriv den i editoren, vælg et eksempel under **Eksempler**, eller start fra **Tilføj et metriknavn**, som viser dit projekts metrikker med de navne, PromQL giver dem.

### Kør den

Klik på **Kør forespørgsel**, eller tryk på Ctrl+Enter (⌘+Enter på en Mac). **Graf** tegner forespørgslen over tidsintervallet; **Tabel** viser hver series værdi ved slutningen af det.
:::

Et par forespørgsler at starte med:

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

Editoren viser, hvad der gik galt med en forespørgsel, der ikke kan køres, og hvor: ved `rate(http_requests_total)` siger den for eksempel, at funktionen skal have et interval som `[5m]`.

## Når en forespørgsel ikke finder noget

Prometheus svarer ens på et forkert skrevet metriknavn og på en stille time: med ingenting. OneUptime siger, hvilken af de to det er. Årsagen står under forespørgslen på fanen **PromQL**, i indstillingerne for en [dashboardwidget](/docs/dashboards/data-sources) og i en [metrik-monitor](/docs/monitor/metrics-monitor) samt i selve widgetten, under den linje, der siger, at der ikke er nogen data.

| Hvad der står | Hvad du kan gøre |
| --- | --- |
| Der er ingen metrik, der hedder `http_requsts_total`. Mente du `http_requests_total`? | Klik på det foreslåede navn, så erstatter det dit i forespørgslen. Hvis der ikke foreslås noget, skal du kontrollere, at metrikken bliver sendt. |
| `http_requests_total` har ikke etiketten `staus_code`. Metrikken har `status_code`, `method`. | Brug en etiket, som metrikken har. De etiketter, der ligner din mest, står først. |
| `http_requests_total` har data i dette tidsrum, men ingen med `method="PUT"`. | Kontrollér værdien: Metrikken har etiketten, men aldrig med denne værdi. |
| `http_requests_total` findes, men har ingen data i dette tidsrum. | Se på et længere tidsrum, eller kontrollér, hvad der sender metrikken. |
| `rate()` kræver mindst to datapunkter i sit interval, og `http_requests_total` har færre i `[1m]`. Prøv `[5m]`. | Brug det længere interval. OpenTelemetry sender en metrik én gang i minuttet, medmindre andet er angivet, så `[1m]` indeholder ofte kun et enkelt punkt. |
| `histogram_quantile()` kræver etiketten `le`, og denne forespørgsel udelader den. | Behold etiketten, når du aggregerer buckets: `sum by (le) (...)`. |
| Metrikkerne og etiketterne i denne forespørgsel findes, men den giver intet resultat i dette tidsrum. | Navnene er rigtige. Se på resten af forespørgslen: En sammenligning som `> 0.5` gælder måske ikke for nogen serie. |

- **Kun det, du må læse, bliver sagt.** En metrik fra en tjeneste, du ikke må læse, findes ikke for dig.
- **Et [offentligt dashboard](/docs/dashboards/sharing) siger kun, at der ikke er nogen data.** De besøgende får ikke at vide, hvilke metrikker og etiketter dit projekt har.
- **Grafana viser ikke årsagen.** API'et besvarer et tomt resultat, som Prometheus gør. Kør forespørgslen på fanen **PromQL** for at læse årsagen.

## Sådan navngives metrikker

OneUptime gemmer metrikker på OpenTelemetrys måde. PromQL læser dem med de navne, som Prometheus' egen OpenTelemetry-understøttelse giver dem, så en forespørgsel, der er skrevet til Prometheus, virker her:

| I OneUptime | I PromQL |
| --- | --- |
| En gauge `system.cpu.utilization`, i `1` | `system_cpu_utilization_ratio` eller `system_cpu_utilization` |
| En gauge `system.memory.usage`, i `By` | `system_memory_usage_bytes` eller `system_memory_usage` |
| En tæller `http.requests` | `http_requests_total` eller `http_requests` |
| Et histogram `http.server.request.duration`, i `s` | `http_server_request_duration_seconds_bucket` (med `le`), `_count` og `_sum`, eller de samme uden `_seconds` |
| En summary `rpc.latency` | `rpc_latency` (med `quantile`), `_count` og `_sum` |
| En attribut `http.route` | Etiketten `http_route` |
| En ressourceattribut `service.name` | Etiketten `resource_service_name` og `job` |
| En ressourceattribut `service.instance.id` | Etiketten `resource_service_instance_id` og `instance` |

- **Punktummer og bindestreger bliver til understreger** i metrik- og etiketnavne. For at angive en metrik eller en etiket præcis, som den er gemt, sætter du navnet i anførselstegn, som Prometheus 3 gør: `{"http.requests", "http.route"="/checkout"}`.
- **Enheden er en del af navnet**, sådan som Prometheus 3 og OpenTelemetry Collector skriver den: `s` tilføjer `_seconds`, `By` `_bytes`, `By/s` `_bytes_per_second` og `%` `_percent`; en gauge i `1` ender på `_ratio` og en tæller på `_total`, og en enhed i krøllede parenteser, som `{request}`, tilføjer intet. Navnet uden enheden finder også metrikken, og **Tilføj et metriknavn** viser hver metrik med den.
- **Delta-tællere lægges sammen** fra starten af forespørgslens tidsinterval, så `rate()` og `increase()` læser dem som enhver anden tæller.
- **Eksponentielle histogrammer** har `_count` og `_sum`, men ingen buckets.
- **En serie slutter, hvor den markeres som forældet**, som i Prometheus. Når en collectors Prometheus-receiver sender en staleness-markør, fordi en scrape fejlede eller serien er forsvundet, finder en selektor intet af serien fra det øjeblik og indtil dens næste måling. Seriens sidste værdi gælder ikke i de fem minutter, som en selektor kigger tilbage. Intervaller, `rate()` og `_over_time`-funktionerne læser kun målingerne.

## Forbind Grafana

:::steps
### Opret en API-nøgle

I OneUptime åbner du **Projektindstillinger → Avanceret → API-nøgler** og klikker på **Opret API-nøgle**. Giv nøglen en rolle, der må læse telemetri, eller tilladelsen Read Metrics.

### Tilføj en Prometheus-datakilde

I Grafana åbner du **Connections → Data sources → Add data source** og vælger **Prometheus**.

### Angiv serverens URL

Sæt **Prometheus server URL** til din OneUptime-adresse efterfulgt af `/api/prometheus`. På OneUptime Cloud er det `https://oneuptime.com/api/prometheus`. Fanen **PromQL** viser adressen på din egen server med en kopiknap.

### Send API-nøglen

Under **HTTP headers** tilføjer du headeren `Authorization` med værdien `Bearer` efterfulgt af et mellemrum og din API-nøgle. Basic-godkendelse virker også: et vilkårligt brugernavn med API-nøglen som adgangskode.

### Angiv scrape-intervallet

Under **Interval behavior** sætter du **Scrape interval** til, hvor ofte dine metrikker sendes: `60s` for OpenTelemetrys SDK'er, medmindre du har angivet andet. Grafana regner med 15 sekunder, så `$__rate_interval` er ét minut dér, og `rate()` finder for få punkter af en metrik, der sendes én gang i minuttet.

### Gem og test

Klik på **Save & test**. Grafana kører en forespørgsel og siger, at datakilden virker.
:::

Enhver anden Prometheus-klient virker på samme måde. Med curl:

```bash title="Forespørg OneUptimes Prometheus-API"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## API'et

API'et besvarer ruterne i Prometheus' HTTP-API, med `GET` eller `POST`, under `/api/prometheus`:

| Rute | Hvad den besvarer |
| --- | --- |
| `/api/v1/query` | En forespørgsel på ét tidspunkt (`time`, som standard nu). |
| `/api/v1/query_range` | En forespørgsel ved hvert `step` fra `start` til `end`. |
| `/api/v1/series` | De serier, `match[]` vælger. |
| `/api/v1/labels` | Etiketnavne for de serier, `match[]` vælger, eller for alle metrikker. |
| `/api/v1/label/<name>/values` | Én etikets værdier. `__name__` viser metriknavnene. |
| `/api/v1/metadata` | Hver metriks type, hjælpetekst og enhed. |

Tidspunkter er Unix-sekunder eller RFC 3339, varigheder er sekunder eller en varighed som `15s`, og svarene er i Prometheus' format. `/api/v1/status/buildinfo` svarer som en Prometheus 3-server; regler og advarsler er tomme, fordi OneUptime advarer med [monitorer](/docs/monitor/metrics-monitor).

Svar gemmes i nogle få sekunder. En forespørgsel, hvis tidspunkt er nu, eller hvis interval slutter nu, udregnes højst én gang hvert 15. sekund og deles af alle, der stiller den og må læse de samme tjenester; et interval på mere end en time udregnes højst hvert 30. sekund, på mere end et døgn hvert 45. og på en uge eller mere hvert 60. Derfor deler seerne af et dashboard ét svar, og dets nyeste punkt kan være så mange sekunder gammelt. En forespørgsel om et tidligere tidspunkt eller interval svarer for præcis det tidspunkt, den spørger om. En forespørgsel, der besvares med et gemt svar, tæller med i de 12.000 anmodninger i minuttet, men ikke i de 1.200.

## Hvad PromQL dækker

- **Selektorer** med alle matchere (`=`, `!=`, `=~`, `!~`), intervaller, `offset`, `@` (med `start()` og `end()`) og underforespørgsler.
- **Operatorer**: aritmetik, sammenligninger (med `bool`), `and`, `or`, `unless` og vektormatchning med `on`, `ignoring`, `group_left` og `group_right`.
- **Aggregeringer**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` og `count_values`, med `by` eller `without`.
- **Funktioner**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, alle `*_over_time`-funktioner, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, matematik- og datofunktionerne og flere til.

Prometheus' funktioner til native histogrammer, såsom `histogram_count()`, er ikke tilgængelige: OneUptime gemmer histogrammer med buckets, som `histogram_quantile()` og serierne `_count` og `_sum` læser.

## Grænser

Hver forespørgsel er afgrænset, så et dashboard med mange paneler ikke kan overbelaste OneUptime:

| Grænse | Værdi |
| --- | --- |
| Punkter i én serie i en intervalforespørgsel | 11.000 |
| Målinger, én forespørgsel må læse og holde | 5.000.000 |
| Metrikpunkter, én selektor må læse | 1.000.000 |
| Metrikker, etiketter eller værdier, én liste kan have | 10.000 |
| Metrikpunkter, en liste over etiketter eller værdier laves af, de nyeste først | 10.000.000 eller 2 GB |
| Tid, en læsning må tage | 30 sekunder |
| Tid, evalueringen må tage | 30 sekunder |
| Hvor langt tilbage en selektor kigger efter en series seneste måling | 5 minutter |
| En underforespørgsels trin, når forespørgslen udelader det | 1 minut |
| Anmodninger, et projekt må sende hvert minut | 12.000 |
| Anmodninger hvert minut, der ikke besvares med et gemt svar | 1.200 |

## Fejlfinding

:::details Grafana siger, at datakilden ikke virker
Tjek, at URL'en ender på `/api/prometheus`, og at headeren `Authorization` indeholder `Bearer`, et mellemrum og API-nøglen. En nøgle uden en rolle, der må læse metrikker, afvises: giv den en under **Projektindstillinger → Avanceret → API-nøgler**.
:::

:::details En metrik fra udforskeren giver ingen resultater
Dens PromQL-navn har understreger, hvor det gemte navn har punktummer, og et histogram læses gennem `_bucket`, `_count` eller `_sum`. **Tilføj et metriknavn** på fanen PromQL viser hvert navn, som PromQL skriver det.
:::

:::details "The query reads more than 1,000,000 metric points"
Forespørgslen beder om mere, end en læsning må rumme. Tilføj etiketmatchere, forkort tidsintervallet, eller brug et større trin.
:::

:::details "This project sent more queries this minute than OneUptime answers."
Projektets dashboards, Grafana og scripts sendte tilsammen mere end 1.200 anmodninger i dette minut, der ikke blev besvaret med et gemt svar, eller mere end 12.000 i alt. Panelerne indlæses igen i næste minut; opdater dashboards sjældnere for at holde dig under grænsen.
:::

## Næste trin

:::cards
- [Metrikudforsker](/docs/telemetry/metrics-explorer): Vis metrikker i diagrammer uden at skrive en forespørgsel.
- [Metrik-monitor](/docs/monitor/metrics-monitor): Få en advarsel om en metrik eller et PromQL-udtryk, med én hændelse pr. serie.
- [Eksterne datakilder](/docs/dashboards/data-sources): Vis PromQL på dine dashboards, over dette projekts metrikker eller en ekstern Prometheus.
- [LogQL](/docs/telemetry/logql): Forespørg logs med LogQL, også fra Grafanas Loki-datakilde.
:::
