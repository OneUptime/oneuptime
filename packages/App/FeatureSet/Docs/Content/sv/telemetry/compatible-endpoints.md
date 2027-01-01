# Prometheus, Loki, Splunk, Datadog & Sentry

Kör du redan Prometheus, en Loki-klient, en Splunk-forwarder, Datadog Agent eller ett Sentry-SDK? Behåll det. OneUptime tar emot det som vart och ett av de här verktygen skickar, på de sökvägar verktyget redan använder, och sparar det som OpenTelemetry-data. Att prova OneUptime kräver bara en ny URL och nyckel, inte en ny instrumentering, och dina drop-filter, scrub-regler, loggpipelines, datalagring och intagningsbudgetar gäller för den här datan som för all annan.

:::cards
- [Prometheus remote write](#prometheus-remote-write): Mätvärden från Prometheus, Grafana Alloy eller vilken annan avsändare av remote write som helst.
- [Loki](#loki): Loggar från Promtail, Grafana Alloy, Fluent Bit eller Vector.
- [Splunk HTTP Event Collector](#splunk-http-event-collector): Loggar och mätvärdeshändelser från vilken HEC-klient som helst.
- [Datadog Agent](#datadog-agent): Mätvärden, loggar och APM-traces från Datadog Agent.
- [Sentry-SDK:er](#sentry-sdker): Fel, transaktioner, loggar, cron-check-ins, feedback och profiler från vilket Sentry-SDK som helst.
:::

## Så fungerar det

```mermaid title="Från verktygen du kör till OneUptime"
flowchart TB
    subgraph tools["Agenterna och SDK:erna du redan kör"]
        direction LR
        prometheus["Prometheus"]
        loki["Loki-klienter"]
        splunk["Splunk HEC-klienter"]
        datadog["Datadog Agent"]
        sentry["Sentry-SDK:er"]
    end
    tools -->|"Deras eget protokoll + din intagningsnyckel"| endpoint["OneUptimes kompatibla endpoints"]
    endpoint --> otlp["Sparas som OpenTelemetry-data"]
    otlp --> signals["Loggar, mätvärden, traces, undantag och profiler"]
```

Varje endpoint svarar så som dess verktyg förväntar sig — en `204` för Prometheus och Loki, HEC:s `{"text": "Success", "code": 0}`, Datadogs `202`, Sentrys händelse-ID — så verktyget rapporterar lyckade och misslyckade anrop som det alltid har gjort. Sedan behandlas datan precis som data från ett OpenTelemetry-SDK.

## Innan du börjar

- **Ett OneUptime-projekt** – i OneUptime Cloud debiteras telemetri per intagen GB, och ett projekt på Free-planen behöver en betalningsmetod innan det kan skicka telemetri.
- **Intagningsnyckel för telemetri** – skapa en **Server**-nyckel under **Produkter → Projektinställningar → Telemetri och APM → Intagningsnycklar** och kopiera dess **Hemlig nyckel**. Varje verktyg skickar den där det skickar sina egna inloggningsuppgifter. En webbläsarapps Sentry-DSN tar i stället en nyckel av typen **Webbläsare**, med webbplatsens ursprung på.
- **Din värd** – exemplen använder `oneuptime.com`. Om du kör OneUptime i egen drift använder du din egen värd.

> [!TIP]
> Fliken Installationsguide på Loggar, Mätvärden, Spår och Undantag har de här verktygen med bland sina sätt att skicka, med din värd och en nyckel du väljer redan ifyllda.

## Endpoints

| Verktyg | Peka det mot | Var nyckeln ska stå |
| --- | --- | --- |
| Prometheus remote write | `https://oneuptime.com/telemetry/prometheus/api/v1/write` | En bearer-token, eller basic auth med nyckeln som lösenord. |
| Loki | `https://oneuptime.com/telemetry/loki/api/v1/push` | Basic auth med nyckeln som lösenord, eller en bearer-token. |
| Splunk HTTP Event Collector | `https://oneuptime.com/telemetry/services/collector` | HEC-token: `Authorization: Splunk <key>`. |
| Datadog Agent | `https://oneuptime.com/telemetry/datadog` | API-nyckeln: `DD-API-KEY`. |
| Sentry-SDK:er | DSN:en `https://<key>@oneuptime.com/telemetry/sentry/1` | DSN:ens publika nyckel. |

Varje endpoint tar också emot nyckeln i headern `x-oneuptime-token`, och headern `x-oneuptime-service-name` anger den tjänst som allt verktyget skickar hör till. En nyckel kan skrivas som sina 32 hexadecimala siffror utan bindestreck; i Sentry-DSN:en och i Datadogs API-nyckel måste den skrivas så.

## Prometheus remote write

Lägg till OneUptime som remote write-mål. Prometheus fortsätter att skrapa som nu och skickar en kopia av varje sample:

```yaml title="prometheus.yml"
remote_write:
  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write
    authorization:
      credentials: YOUR_TELEMETRY_KEY
    send_exemplars: true
```

Med Grafana Alloy lägger du till en `prometheus.remote_write`-komponent och vidarebefordrar dina skrapningar till den:

```text title="config.alloy"
prometheus.remote_write "oneuptime" {
  endpoint {
    url          = "https://oneuptime.com/telemetry/prometheus/api/v1/write"
    bearer_token = "YOUR_TELEMETRY_KEY"
  }
}

prometheus.scrape "app" {
  targets    = [{"__address__" = "localhost:8080"}]
  forward_to = [prometheus.remote_write.oneuptime.receiver]
}
```

Remote write 1.0 och 2.0 tas båda emot, snappy-komprimerade så som alla avsändare skickar dem. För att skicka 2.0, som har med varje series typ, enhet och beskrivning, anger du `protobuf_message: io.prometheus.write.v2.Request` (Prometheus 3) eller `protobuf_message = "io.prometheus.write.v2.Request"` (Alloy). Prometheus skickar exemplars med `send_exemplars: true` när den sparar dem (`--enable-feature=exemplar-storage`); Alloy skickar dem som standard.

Medan OneUptime fortfarande sparar mätvärden som ett projekt skickade tidigare besvaras projektets remote write-requests med `503` och `Retry-After` innan deras innehåll läses, och Prometheus skickar dem igen. En request över en hastighetsgräns besvaras med `429` och `Retry-After`, som Prometheus kastar om inte `retry_on_http_429` är satt i `queue_config`.

### Vad en serie blir

- **Namn och etiketter behålls.** `http_requests_total{job="checkout", code="500"}` är mätvärdet `http_requests_total` med attributen `job` och `code`, så en fråga som flyttas från Grafana hittar det.
- **Jobbet är tjänsten.** Varje `job` blir en tjänst och varje `instance` dess tjänstinstans, så som OpenTelemetrys Prometheus-regler mappar dem.
- **Typer behålls.** Räknare, och ett histograms buckets och antal, är kumulativa summor, så deras takt ritas korrekt i diagram. En typ kommer från metadata som avsändaren skickar med; utan den är ett namn som slutar på `_total` en räknare, och en `_bucket` med en `le`-etikett en histogram-bucket. Remote write 1.0 skickar metadata ungefär en gång i minuten, skilt från samples, och OneUptime kommer ihåg dem: en räknare vars namn inte slutar på `_total` kan vara en gauge under sin första minut.
- **Klassiska histogram visar sina percentiler.** Ett klassiskt histogram behåller sina serier `_bucket`, `_count` och `_sum`. Visa dess mätvärde `_bucket` med P50 till P99 i [Mätvärdesutforskare](/docs/telemetry/metrics-explorer), eller bevaka det med en [metrikövervakning](/docs/monitor/metrics-monitor), så läses det som dess buckets växte med från en scrape till nästa som ett histogram, oavsett vilken request varje bucket kom i. I [PromQL](/docs/telemetry/promql) svarar `histogram_quantile(0.95, sum by (le) (rate(<name>_bucket[5m])))` som i Prometheus.
- **Nativa histogram** blir exponentiella histogram, och nativa histogram med anpassade buckets blir vanliga histogram.
- **Exemplars länkar till traces.** Ett exemplar med en etikett `trace_id` (eller `traceID`) knyter sin datapunkt till den tracen och det spanet: klicka på dess punkt i mätvärdets diagram för att se tracen eller dess loggar. Dess värde och dess andra etiketter behålls inte, och inte heller ett exemplar vars datapunkt kom i en annan request.
- **Behålls inte:** staleness-markörer och andra värden som är NaN eller oändliga, och räknares `_created`-serier. De räknas ändå som skrivna, så att avsändaren inte rapporterar misslyckade samples.
- **Avvisas:** data som ingen version av remote write tillåter, till exempel en serie utan mätvärdesnamn eller ett sample med en negativ tidsstämpel, och samples som är mer än 400 dagar gamla (`TELEMETRY_MAX_AGE_DAYS` på en installation i egen drift). Resten av requesten sparas, och avsändaren får `400` med det som avvisades.

## Loki

OneUptime tar emot Lokis push-API på Lokis egen sökväg, i JSON eller som den snappy-komprimerade protobuf som Promtail och Grafana Alloy skickar. Lägg till OneUptime som klient:

```yaml title="promtail.yaml"
clients:
  - url: https://oneuptime.com/telemetry/loki/api/v1/push
    bearer_token: YOUR_TELEMETRY_KEY
```

Fluent Bits `loki`-output tar värden och sökvägen var för sig:

```text title="fluent-bit.conf"
[OUTPUT]
    Name         loki
    Match        *
    Host         oneuptime.com
    Port         443
    Tls          On
    Uri          /telemetry/loki/api/v1/push
    Http_User    oneuptime
    Http_Passwd  YOUR_TELEMETRY_KEY
    Labels       job=fluent-bit
```

OneUptime svarar som Loki gör: `204` när en push är sparad, `400` för en som den inte kan läsa, `413` för en över gränserna nedan, `401` för en saknad eller okänd nyckel, `403` för en förbrukad dagsbudget, `429` med `Retry-After` över en hastighetsgräns och `503` när den inte kan ta emot en just nu. Promtail, Alloy och Vector försöker igen vid `429` eller `503` och kastar varje annan avvisad batch och loggar varför; Fluent Bit kastar en `400` och försöker igen med allt annat, upp till sin `Retry_Limit`.

### Vad en ström blir

- **Varje post är en logg**, med sin egen tidsstämpel på nanosekunden och sin rad som innehåll.
- **Etiketter och strukturerad metadata är attribut**, under de namn de har i Loki.
- **Tjänsten** kommer från den första av `service_name`, `service`, `app`, `application`, `name`, `app_kubernetes_io_name`, `container`, `container_name`, `component`, `workload` och `job` som en ström har, så som Loki hittar den. En `host`- eller `hostname`-etikett anger värden.
- **Nivån** kommer från en `level`-, `detected_level`- eller `severity`-etikett eller -metadata, annars från ett logfmt-`level=` eller en JSON-rads `level`-fält.
- **Spårkontext:** ett `trace_id` och `span_id` i den strukturerade metadatan kopplar loggen till dess trace.

## Splunk HTTP Event Collector

Använd OneUptime som HTTP Event Collector, med din intagningsnyckel som HEC-token. Splunks loggdrivrutin för Docker lägger till sökvägen själv, så den tar bara värden:

```bash
docker run \
  --log-driver=splunk \
  --log-opt splunk-url=https://oneuptime.com \
  --log-opt splunk-token=YOUR_TELEMETRY_KEY \
  --log-opt splunk-format=json \
  your-image
```

Alla andra HEC-klienter postar till `/services/collector/event` eller `/services/collector/raw`. Så här skickar du en händelse:

```bash
curl https://oneuptime.com/telemetry/services/collector/event \
  -H "Authorization: Splunk YOUR_TELEMETRY_KEY" \
  -d '{"event": "Payment failed for order 42", "sourcetype": "app", "fields": {"service": "checkout"}}'
```

En `200` med `{"text": "Success", "code": 0}` betyder att händelsen togs emot. Endpointen svarar också med HEC:s egna koder — `No data` (5), `Invalid data format` (6) med numret på händelsen som inte var giltig, och `Event field is required` (12) — och besvarar `GET /services/collector/health` utan token.

### Vad en händelse blir

- **En logg**, med händelsens `time` som tidsstämpel. Är händelsen en sträng är den innehållet; är den ett objekt är `message`, `msg`, `log`, `line` eller `text` innehållet, och dess övriga fält är attribut. En JSON-rad från en container, som Docker-drivrutinen lägger i `line` som ett objekt, läses på samma sätt: dess eget meddelande är innehållet, dess `level` är loggens nivå, och dess övriga fält är attribut som `line.order`.
- **Metadatan behålls:** `host` är värden, och `source`, `sourcetype` och `index` sparas som `com.splunk.source`, `com.splunk.sourcetype` och `com.splunk.index`. Frågesträngens `host`, `source`, `sourcetype` och `index` fyller i det som en händelse utelämnar.
- **Fälten är attribut.** Ett `service.name`-fält anger tjänsten, och det gör även en loggs `service`-fält.
- **Mätvärdeshändelser** (`"event": "metric"`, med `metric_name` och `_value`, eller `metric_name:<name>`-fält) sparas som mätvärden, aldrig som loggar.
- **Erbjuds inte:** indexer acknowledgement. En klient som ber om det får inget `ackId`.

## Datadog Agent

Peka Agentens mätvärden, loggar och APM-traces mot OneUptime, med din intagningsnyckel som dess API-nyckel:

```yaml title="datadog.yaml"
api_key: YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS
dd_url: https://oneuptime.com/telemetry/datadog
logs_enabled: true
logs_config:
  use_http: true
  logs_dd_url: oneuptime.com:443
apm_config:
  enabled: true
  apm_dd_url: https://oneuptime.com/telemetry/datadog
process_config:
  process_collection:
    enabled: false
```

Agenten lägger till sina egna sökvägar på `dd_url` och `apm_dd_url` och skickar loggar till `/api/v2/logs` på den värd och port som `logs_dd_url` anger. OneUptime besvarar de sökvägarna i roten bara för en request som har en `DD-API-KEY`-header. Starta om Agenten efter ändringen; `datadog-agent status` visar dess API-nyckel som giltig när OneUptime accepterar den.

### Vad Agentens data blir

- **Mätvärden** behåller sina namn. Gauges förblir gauges, counts blir summor och rates blir gauges av sitt värde per sekund.
- **Distributions** blir summaries med sitt antal, sin summa, sitt minimum och sitt maximum.
- **Service checks** blir ett mätvärde som heter som checken, vars värde är checkens status: 0 OK, 1 varning, 2 kritisk, 3 okänd.
- **Loggar** behåller sitt meddelande, sin status, värd och tjänst, och resten av sina fält som attribut.
- **APM-traces** visas i Spår. Varje span heter som sin resurs (`GET /users/:id`, en fråga) och hör till sin tjänst; ett span som en integration har gett ett eget tjänstnamn, som `checkout-postgres`, hör till den tjänst som gjorde anropet. Dess operationsnamn och typ behålls som `datadog.operation_name` och `datadog.span_type`.
- **Fel** i ett span visas i Undantag, med den stack trace som tracern registrerade.
- **Taggar är attribut**, och taggarna `service`, `env` och `version` anger tjänsten, dess miljö och dess version. Ett spans HTTP- och databastaggar skrivs också under sina OpenTelemetry-namn: `http.status_code` som `http.response.status_code`, `db.type` som `db.system.name`.
- **Läses inte än:** processer, containrar, nätverksdata och profiler. Låt dem vara avstängda i `datadog.yaml`, som ovan. Agentens APM-statistik tas emot och behålls inte: OneUptime beräknar sin egen utifrån spannen.

Datadogs HTTP API-klienter — ett loggbibliotek som postar till `/api/v2/logs`, ett skript som postar serier — kan skicka till samma endpoint med headern `DD-API-KEY`.

### Utan Agent

dd-trace-go kan själv skicka sina traces till OneUptime, med din intagningsnyckel som lösenord i sin Agent-URL:

```bash
DD_TRACE_AGENT_URL=https://oneuptime:YOUR_TELEMETRY_KEY@oneuptime.com/telemetry/datadog
```

Tracerna för Python och Node.js utelämnar URL:ens sökväg och lösenord, så skicka deras traces via Agenten.

## Sentry-SDK:er

Byt ut DSN:en där du konfigurerar Sentry. Resten av din Sentry-kod förblir som den är:

```javascript
Sentry.init({
  dsn: "https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
  release: "checkout@1.4.2",
  environment: "production",
});
```

```python
sentry_sdk.init(
    dsn="https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",
    release="checkout@1.4.2",
    environment="production",
)
```

Ettan `1` i slutet av DSN:en krävs av Sentrys SDK:er och läses inte. En webbläsarapps DSN är offentlig, så använd en intagningsnyckel av typen **Webbläsare** där, med webbplatsens ursprung på. Allt den skickar arkiveras då som RUM-telemetri för den webbläsarappen, aldrig som en backend-tjänst.

### Vad ett kuvert blir

- **Fel** visas i Undantag, med sina stack traces och de undantag som orsakade dem, grupperade som alla andra undantag. Varje fel är ett span i sin trace, under det span som var aktivt.
- **Transaktioner** och deras spans visas i Spår.
- **Sentry-loggar** och meddelanden som fångats med `capture_message` visas i Loggar.
- **Cron-check-ins** visas i Loggar, en post per check-in, med monitorns slug i `sentry.monitor.slug` och dess status i `sentry.check_in.status`. En check-in som misslyckades, tog för lång tid eller uteblev loggas på nivån Error. För att få veta när ett jobb misslyckas eller inte körs skapar du en [loggövervakning](/docs/monitor/logs-monitor) på dess slug.
- **Användarfeedback**, från Sentrys feedbackwidget eller `capture_user_feedback`, visas i Loggar, i den trace den skickades från. Dess `sentry.feedback.associated_event_id` är `sentry.event_id` för det fel den gäller.
- **Profiler**, av transaktioner och från kontinuerlig profilering, visas i Profiler som wall time-profiler, länkade till sin transaktions trace. Android-profiler läses inte än.
- **Tjänsten** är en `service`-tagg, annars releasens namn före `@`: `checkout@1.4.2` är `checkout`. Releasen är tjänstens version, och miljön behålls.
- **Behålls inte:** sessioner, replays och bilagor. SDK:t skickar dem fortfarande; OneUptime tar emot dem och kastar dem.

## Gränser och intagningsbudgetar

- **Requeststorlek** – OneUptimes ingress tar emot requests på upp till 4 MB under `/telemetry`, och varje requests innehåll får bli högst 50 MB när det dekomprimeras, oavsett vilken klient som skickar den.
- **Poster i en request** – när posterna i en request har lästs får de ta högst 256 MB av serverns minne, så att ingen enskild request kan förbruka det. Varje sample, logg, händelse och span räknas som minst 1 KB, plus sin text och sina etiketter, även de som hör till dess serie eller ström. En request med många små poster avvisas därför långt innan den blir 50 MB när den dekomprimeras: högst omkring 260 000 får plats, och färre ju fler etiketter de har. I ett JSON-innehåll räknas varje objekt, array och sträng, även namnen, som 256 byte, och ett MessagePack-innehåll får innehålla högst 1 000 000 värden.
- **En request som avvisas med `413`** – den är över en av de här gränserna, så skicka färre poster i varje request: sänk `max_samples_per_send` i `queue_config` i Prometheus och Alloy, och batchstorleken i en klient som skickar loggar. Standardvärdena ligger långt under gränserna: Prometheus och Alloy skickar 2 000 samples per request, och Promtail och Alloy batcher på 1 MB loggar.
- **Intagningsbudgetar** – Prometheus remote write och Loki kontrolleras mot budgeten för mätvärden eller loggar innan deras innehåll läses, och avvisas med `403` när den är förbrukad. Varje request räknas sedan med den storlek den sparas i, som en OTLP-request, även mot ett teams eller en etiketts budgetar. En HEC-batch, en Datadog-nyttolast eller ett Sentry-kuvert kan innehålla flera signaler, så varje signal räknas mot sin egen budget när den sparas, och kastas när den budgeten är förbrukad: loggarna och mätvärdeshändelserna i en HEC-batch och varje objekt i ett Sentry-kuvert räknas mot sin egen signal – dess profiler mot profilbudgeten, dess check-ins och feedback mot loggbudgeten – medan dess bilagor, replays och sessioner, som inte behålls, inte räknas mot någon.

## Felsökning

### Alla requests avvisas med 401

Nyckeln kom inte fram dit där endpointen letar efter den, eller så är den inte en nyckel i det här projektet. Jämför verktygets inställning för inloggningsuppgifter med tabellen [Endpoints](#endpoints), och kontrollera att nyckeln inte är avstängd eller har gått ut.

### Ett Sentry-SDK säger att DSN:en är ogiltig

Sentrys SDK:er avvisar en DSN vars nyckel har bindestreck. Skriv nyckeln som sina 32 hexadecimala siffror, utan bindestrecken.

### Datadog-mätvärden kommer fram, men inte loggar

Kontrollera att `logs_config.use_http` är `true` och att `logs_config.logs_dd_url` är en värd och port, inte en URL. Agenten skickar loggar över TCP när `use_http` inte är satt.

### En Datadog-logg länkas inte till sin trace

Tracern skrev bara de lägsta 64 bitarna av trace-ID:t i loggen. Sätt `DD_TRACE_128_BIT_TRACEID_LOGGING_ENABLED=true` på tracern, så att den skriver hela ID:t.

### Prometheus rapporterar 415

Avsändaren bad om ett remote write-protokoll som OneUptime inte läser. Skicka remote write 1.0 eller 2.0.
