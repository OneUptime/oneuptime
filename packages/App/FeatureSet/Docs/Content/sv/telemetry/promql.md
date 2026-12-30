# Fråga efter mätvärden med PromQL

PromQL är frågespråket i Prometheus, och det som de flesta som visar mätvärden i diagram redan kan. OneUptime läser ditt projekts mätvärden med det: på fliken **PromQL** under Mätvärden, och via ett Prometheus-kompatibelt API som Grafana, eller vilket verktyg som helst med en Prometheus-datakälla, kan anslutas till.

:::cards
- [Skriv en fråga](#skriv-en-fråga): Kör PromQL på sidan Mätvärden och se en graf eller en tabell.
- [Så namnges mätvärden](#så-namnges-mätvärden): Hur namn och attribut från OpenTelemetry läses i PromQL.
- [Anslut Grafana](#anslut-grafana): Lägg till OneUptime som en Prometheus-datakälla.
- [Gränser](#gränser): Vad en fråga får läsa, och hur länge.
:::

## Så fungerar det

Fliken PromQL och Grafana ställer sina frågor till samma API. OneUptime kontrollerar att anroparen får läsa projektets mätvärden, läser bara de tjänster som anroparen får läsa och utvärderar frågan på samma sätt som Prometheus.

```mermaid title="Från en PromQL-fråga till dina mätvärden och tillbaka"
flowchart TB
    T["Fliken PromQL,<br/>Grafana eller curl"] --> A["/api/prometheus:<br/>kontrollerar vem<br/>som frågar"]
    A --> E["Utvärderar frågan<br/>som Prometheus gör"]
    E --> M["Läser projektets mätvärden<br/>bara från de tjänster<br/>anroparen får läsa"]
    M --> R["Svarar i<br/>Prometheus-format"]
```

## Innan du börjar

- **Mätvärden som kommer in.** Skicka dem med [OpenTelemetry](/docs/telemetry/open-telemetry), eller från en agent som [OpenTelemetry Collector för värdar](/docs/telemetry/host-otel-collector).
- **En roll som får läsa mätvärden.** Projektägare, Projektadministratör, Projektmedlem, Tittare, Telemetriadministratör, Telemetrimedlem eller Telemetritittare, eller en anpassad roll med behörigheten Read Metrics. En roll som är begränsad till vissa tjänster läser bara deras mätvärden.
- **För Grafana eller ett skript: en API-nyckel för projektet** med en av de rollerna eller behörigheten Read Metrics. Se [Skapa en API-nyckel](/docs/api-reference/api-reference#skapa-en-api-nyckel). På OneUptime Cloud kräver API-nycklar planen **Growth**.

## Skriv en fråga

:::steps
### Öppna PromQL

Öppna **Mätvärden** och klicka på fliken **PromQL**.

### Skriv frågan

Skriv den i redigeraren, välj ett exempel under **Exempel**, eller börja från **Lägg till ett mätvärdesnamn**, som listar ditt projekts mätvärden med de namn som PromQL ger dem.

### Kör den

Klicka på **Kör fråga**, eller tryck på Ctrl+Enter (⌘+Enter på en Mac). **Graf** ritar frågan över tidsintervallet; **Tabell** visar varje series värde i slutet av intervallet.
:::

Några frågor att börja med:

```text title="PromQL"
# Requests per second, by service
sum by (job) (rate(http_requests_total[5m]))

# The 95th percentile of a latency histogram
histogram_quantile(0.95, sum by (le) (rate(http_server_request_duration_seconds_bucket[5m])))

# The five hosts using the most memory
topk(5, system_memory_usage)
```

Redigeraren visar vad som gick fel med en fråga som inte går att köra, och var: `rate(http_requests_total)` säger till exempel att funktionen behöver ett intervall som `[5m]`.

## När en fråga inte hittar något

Prometheus svarar likadant på ett felskrivet mätvärdesnamn och på en lugn timme: med ingenting. OneUptime säger vilket av de två det är. Orsaken står under frågan på fliken **PromQL**, i inställningarna för en [widget på en instrumentpanel](/docs/dashboards/data-sources) och i en [metrikövervakning](/docs/monitor/metrics-monitor), och i själva widgeten, under raden som säger att det inte finns några data.

| Vad det står | Vad du kan göra |
| --- | --- |
| Det finns inget mätvärde som heter `http_requsts_total`. Menade du `http_requests_total`? | Klicka på det föreslagna namnet, så ersätter det ditt i frågan. Om inget föreslås kontrollerar du att mätvärdet skickas. |
| `http_requests_total` har inte etiketten `staus_code`. Mätvärdet har `status_code`, `method`. | Använd en etikett som mätvärdet har. De som mest liknar din står först. |
| `http_requests_total` har data i det här tidsintervallet, men inga med `method="PUT"`. | Kontrollera värdet: mätvärdet har etiketten, men aldrig med det här värdet. |
| `http_requests_total` finns, men har inga data i det här tidsintervallet. | Titta på ett längre tidsintervall, eller kontrollera vad som skickar mätvärdet. |
| `rate()` behöver minst två datapunkter i sitt intervall, och `http_requests_total` har färre i `[1m]`. Prova `[5m]`. | Använd det längre intervallet. OpenTelemetry skickar ett mätvärde en gång i minuten om inget annat anges, så `[1m]` innehåller ofta bara en enda punkt. |
| `histogram_quantile()` behöver etiketten `le`, och den här frågan utelämnar den. | Behåll etiketten när du aggregerar buckets: `sum by (le) (...)`. |
| Mätvärdena och etiketterna i den här frågan finns, men den ger inget resultat i det här tidsintervallet. | Namnen är rätt. Titta på resten av frågan: en jämförelse som `> 0.5` kanske inte gäller för någon serie. |

- **Bara det du får läsa sägs.** Ett mätvärde från en tjänst som du inte får läsa finns inte för dig.
- **En [offentlig instrumentpanel](/docs/dashboards/sharing) säger bara att det inte finns några data.** Besökarna får inte veta vilka mätvärden och etiketter ditt projekt har.
- **Grafana visar inte orsaken.** API:et besvarar ett tomt resultat på samma sätt som Prometheus. Kör frågan på fliken **PromQL** för att läsa orsaken.

## Så namnges mätvärden

OneUptime lagrar mätvärden på OpenTelemetrys sätt. PromQL läser dem med de namn som Prometheus eget stöd för OpenTelemetry ger dem, så en fråga som är skriven för Prometheus fungerar även här:

| I OneUptime | I PromQL |
| --- | --- |
| En gauge `system.cpu.utilization`, i `1` | `system_cpu_utilization_ratio` eller `system_cpu_utilization` |
| En gauge `system.memory.usage`, i `By` | `system_memory_usage_bytes` eller `system_memory_usage` |
| En räknare `http.requests` | `http_requests_total` eller `http_requests` |
| Ett histogram `http.server.request.duration`, i `s` | `http_server_request_duration_seconds_bucket` (med `le`), `_count` och `_sum`, eller samma utan `_seconds` |
| En summary `rpc.latency` | `rpc_latency` (med `quantile`), `_count` och `_sum` |
| Ett attribut `http.route` | Etiketten `http_route` |
| Ett resursattribut `service.name` | Etiketten `resource_service_name`, och `job` |
| Ett resursattribut `service.instance.id` | Etiketten `resource_service_instance_id`, och `instance` |

- **Punkter och bindestreck blir understreck** i namn på mätvärden och etiketter. Om du vill ange ett mätvärde eller en etikett exakt som namnet är lagrat sätter du det inom citattecken, som Prometheus 3 gör: `{"http.requests", "http.route"="/checkout"}`.
- **Enheten är en del av namnet**, så som Prometheus 3 och OpenTelemetry Collector skriver den: `s` lägger till `_seconds`, `By` `_bytes`, `By/s` `_bytes_per_second` och `%` `_percent`; en gauge i `1` slutar på `_ratio` och en räknare på `_total`, och en enhet inom klammerparenteser, som `{request}`, lägger inte till något. Namnet utan enheten hittar också mätvärdet, och **Lägg till ett mätvärdesnamn** listar varje mätvärde med den.
- **Deltaräknare summeras** från början av frågans tidsintervall, så `rate()` och `increase()` läser dem som vilken annan räknare som helst.
- **Exponentiella histogram** har `_count` och `_sum`, men inga buckets.
- **En serie slutar där den markeras som inaktuell**, som i Prometheus. När Prometheus-mottagaren i en collector skickar en staleness-markör, eftersom en skrapning misslyckades eller serien har försvunnit, hittar en selektor inget av serien från det ögonblicket fram till nästa sampel. Seriens senaste värde gäller inte under de fem minuter som en selektor letar bakåt. Intervall, `rate()` och `_over_time`-funktionerna läser bara sampel.

## Anslut Grafana

:::steps
### Skapa en API-nyckel

Öppna **Projektinställningar → Avancerad → API-nycklar** i OneUptime och klicka på **Skapa API-nyckel**. Ge nyckeln en roll som får läsa telemetri, eller behörigheten Read Metrics.

### Lägg till en Prometheus-datakälla

Öppna **Connections → Data sources → Add data source** i Grafana och välj **Prometheus**.

### Ange serverns URL

Ställ in **Prometheus server URL** på din OneUptime-adress följd av `/api/prometheus`. På OneUptime Cloud är det `https://oneuptime.com/api/prometheus`. Fliken **PromQL** visar adressen till din egen server, med en knapp för att kopiera den.

### Skicka API-nyckeln

Under **HTTP headers** lägger du till huvudet `Authorization` med värdet `Bearer` följt av ett mellanslag och din API-nyckel. Basic-autentisering fungerar också: valfritt användarnamn, med API-nyckeln som lösenord.

### Ange scrape-intervallet

Under **Interval behavior** anger du i **Scrape interval** hur ofta dina mätvärden skickas: `60s` för OpenTelemetrys SDK:er, om du inte har angett något annat. Grafana utgår från 15 sekunder, så `$__rate_interval` är en minut där, och `rate()` hittar för få punkter av ett mätvärde som skickas en gång i minuten.

### Spara och testa

Klicka på **Save & test**. Grafana kör en fråga och meddelar att datakällan fungerar.
:::

Alla andra Prometheus-klienter fungerar på samma sätt. Med curl:

```bash title="Fråga OneUptimes Prometheus-API"
curl -H "Authorization: Bearer $ONEUPTIME_API_KEY" \
  "https://oneuptime.com/api/prometheus/api/v1/query?query=up"
```

## API:t

API:t svarar på rutterna i Prometheus HTTP-API, med `GET` eller `POST`, under `/api/prometheus`:

| Rutt | Vad den svarar med |
| --- | --- |
| `/api/v1/query` | En fråga vid en tidpunkt (`time`, som standard nu). |
| `/api/v1/query_range` | En fråga vid varje `step` från `start` till `end`. |
| `/api/v1/series` | De serier som `match[]` väljer. |
| `/api/v1/labels` | Etikettnamn, för de serier som `match[]` väljer eller för alla mätvärden. |
| `/api/v1/label/<name>/values` | En etiketts värden. `__name__` listar namnen på mätvärdena. |
| `/api/v1/metadata` | Varje mätvärdes typ, hjälptext och enhet. |

Tider anges i Unix-sekunder eller RFC 3339, varaktigheter i sekunder eller som en varaktighet som `15s`, och svaren är i Prometheus-format. `/api/v1/status/buildinfo` svarar som en Prometheus 3-server; regler och larm är tomma, eftersom OneUptime larmar med [monitorer](/docs/monitor/metrics-monitor).

Svar sparas i några sekunder. En fråga vars tid är nu, eller vars intervall slutar nu, beräknas högst en gång var 15:e sekund och delas av alla som ställer den och får läsa samma tjänster; ett intervall på mer än en timme beräknas högst var 30:e sekund, på mer än ett dygn var 45:e och på en vecka eller mer var 60:e. Därför delar de som tittar på en instrumentpanel ett svar, och dess nyaste punkt kan vara så många sekunder gammal. En fråga om en tidigare tid eller ett tidigare intervall svarar för exakt den tid den frågar om. En fråga som besvaras med ett sparat svar räknas in i de 12 000 anropen per minut, men inte i de 1 200.

## Vad PromQL omfattar

- **Selektorer** med alla matchare (`=`, `!=`, `=~`, `!~`), intervall, `offset`, `@` (med `start()` och `end()`) och underfrågor.
- **Operatorer**: aritmetik, jämförelser (med `bool`), `and`, `or`, `unless`, och vektormatchning med `on`, `ignoring`, `group_left` och `group_right`.
- **Aggregeringar**: `sum`, `avg`, `min`, `max`, `count`, `group`, `stddev`, `stdvar`, `topk`, `bottomk`, `quantile` och `count_values`, med `by` eller `without`.
- **Funktioner**: `rate`, `irate`, `increase`, `delta`, `idelta`, `deriv`, `predict_linear`, `histogram_quantile`, alla `*_over_time`-funktioner, `changes`, `resets`, `absent`, `label_replace`, `label_join`, `sort`, `clamp`, `round`, de matematiska funktionerna och datumfunktionerna, med mera.

Prometheus funktioner för native histograms, som `histogram_count()`, finns inte: OneUptime lagrar histogram med buckets, och de läses av `histogram_quantile()` och serierna `_count` och `_sum`.

## Gränser

Varje fråga är begränsad, så att en instrumentpanel med många paneler inte kan överbelasta OneUptime:

| Gräns | Värde |
| --- | --- |
| Punkter i en serie i en intervallfråga | 11 000 |
| Sampel som en fråga får läsa och hålla | 5 000 000 |
| Datapunkter som en selektor får läsa | 1 000 000 |
| Mätvärden, etiketter eller värden som en lista kan innehålla | 10 000 |
| Datapunkter som en lista över etiketter eller värden görs av, de nyaste först | 10 000 000 eller 2 GB |
| Tid som en läsning får ta | 30 sekunder |
| Tid som utvärderingen får ta | 30 sekunder |
| Hur långt bakåt en selektor letar efter en series senaste sampel | 5 minuter |
| En underfrågas steg, när frågan utelämnar det | 1 minut |
| Anrop som ett projekt får skicka varje minut | 12 000 |
| Anrop varje minut som inte besvaras med ett sparat svar | 1 200 |

## Felsökning

:::details Grafana säger att datakällan inte fungerar
Kontrollera att URL:en slutar på `/api/prometheus` och att huvudet `Authorization` innehåller `Bearer`, ett mellanslag och API-nyckeln. En nyckel utan någon roll som får läsa mätvärden avvisas: ge den en under **Projektinställningar → Avancerad → API-nycklar**.
:::

:::details Ett mätvärde från utforskaren hittar ingenting
Dess PromQL-namn har understreck där det lagrade namnet har punkter, och ett histogram läses via `_bucket`, `_count` eller `_sum`. **Lägg till ett mätvärdesnamn** på fliken PromQL listar alla namn så som PromQL skriver dem.
:::

:::details "The query reads more than 1,000,000 metric points"
Frågan begär mer än en läsning får hålla. Lägg till etikettmatchare, korta tidsintervallet eller använd ett större steg.
:::

:::details "This project sent more queries this minute than OneUptime answers."
Projektets instrumentpaneler, Grafana och skript skickade tillsammans fler än 1 200 anrop den här minuten som inte besvarades med ett sparat svar, eller fler än 12 000 totalt. Panelerna laddas igen nästa minut; uppdatera instrumentpanelerna mer sällan för att hålla dig under gränsen.
:::

## Nästa steg

:::cards
- [Mätvärdesutforskare](/docs/telemetry/metrics-explorer): Visa mätvärden i diagram utan att skriva en fråga.
- [Metrikövervakning](/docs/monitor/metrics-monitor): Larma om ett mätvärde eller ett PromQL-uttryck, med en incident per serie.
- [Externa datakällor](/docs/dashboards/data-sources): Visa PromQL i diagram på dina instrumentpaneler, över det här projektets mätvärden eller en extern Prometheus.
- [LogQL](/docs/telemetry/logql): Fråga loggar med LogQL, även från Grafanas Loki-datakälla.
:::
