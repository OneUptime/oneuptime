# Import fra Grafana og Datadog

Hent et dashboard, du har bygget i Grafana eller Datadog, eller de advarselsregler, du har skrevet til Prometheus, Grafana eller Datadog, ind i OneUptime. Du indsætter eller uploader filen, ser hvad hvert panel og hver regel bliver til, og først derefter opretter du dashboardet eller monitorerne.

:::cards
- [Importér et dashboard](#importér-et-dashboard): JSON-modellen fra et Grafana-dashboard eller eksporten af et Datadog-dashboard.
- [Importér advarselsregler](#importér-advarselsregler): Prometheus-regelfiler, Grafana-advarselsregler og Datadog-monitorer.
- [Sådan omdannes hvert element](#sådan-omdannes-hvert-element): Præcist, omtrentligt eller slet ikke, og hvorfor.
- [Omdan en forespørgsel med OneUptime AI](#omdan-en-forespørgsel-med-oneuptime-ai): Til en forespørgsel, som ingen regel omdanner.
:::

## Sådan foregår en import

OneUptime læser filen i din browser og omdanner hvert panel, hver widget, hver variabel og hver regel for sig. Forhåndsvisningen viser dem alle med det, hver af dem bliver til. Intet oprettes, før du vælger at oprette det, og så oprettes det med dine egne tilladelser, sådan som dashboard- og monitorformularerne opretter det.

```mermaid title="Fra en fil til et dashboard eller monitorer"
flowchart TB
    F["Eksporten af et<br/>dashboard, eller<br/>alarmregler"] --> R["Læst i din browser"]
    R --> P["Forhåndsvisningen: hvert<br/>element og hvad<br/>det bliver til"]
    P --> A["OneUptime AI, hvis du<br/>beder om det: én<br/>forespørgsel ad gangen"]
    A --> P
    P --> C["Et dashboard, eller<br/>monitorer"]
```

## Før du begynder

- De importerede widgets og monitorer læser dette projekts egne metrikker og logs. Send dem med OpenTelemetry eller Datadog Agent, eller med Prometheus remote write for metrikker og Lokis push-API for logs, så beholder de de navne, de har der.
- At importere et dashboard kræver en rolle, der må oprette dashboards, og at importere advarselsregler en rolle, der må oprette monitorer.
- En fil må fylde op til 10 MB, og op til 500 af dens paneler eller regler læses.

## Importér et dashboard

:::steps
### Åbn dashboardimporten

Åbn **Produkter → Dashboards**, og derefter **Flere indstillinger → Importér fra Grafana eller Datadog**.

### Indsæt dashboardet

Kopiér JSON-modellen fra dashboardets indstillinger i Grafana. Eksportér dashboardets JSON i Datadog. Indsæt det, eller vælg **Upload en fil**, og vælg derefter **Forhåndsvisning**.

### Opret dashboardet

Tjek hvad hvert panel og hver variabel bliver til, giv dashboardet et navn, og vælg **Opret dashboard**. Det nye dashboard åbnes.
:::

Grafanas PromQL beholdes, som det er skrevet: OneUptime udfylder `$__interval`, `$__rate_interval` og `$__range`, som Grafana gør, og en variabel på All matcher alle værdier. Fra 19.1.0 følger `$__rate_interval`, hvor ofte en metrik sendes, hvilket Grafana skal have at vide: Den ser mindst ét minut tilbage for en metrik, der sendes hvert 15. sekund, og mindst fire minutter for en, der sendes én gang i minuttet.

En Datadog-forespørgsel bliver til PromQL over de metrikker, Datadog Agent har sendt: `avg:system.cpu.user{host:web-1}` læser `system_cpu_user{resource_host_name="web-1"}`, og `.as_count()` gør en optælling, som Agent sendte som en rate, tilbage til det antal, der blev talt i hvert interval. En Datadog-widget, der viser en liste over logs, bliver til en **Logstrøm**, og en tidsserie, der tæller dem, til et **Logdiagram**, begge over de logs, Datadog Agent har sendt, og filtreret med Datadogs søgning.

## Importér advarselsregler

:::steps
### Åbn advarselsimporten

Åbn **Produkter → Monitorer**, og derefter **Flere indstillinger → Importér advarsler**.

### Indsæt reglerne

Indsæt en Prometheus-regelfil eller en PrometheusRule-ressource, Grafanas eksport af dets advarselsregler eller Datadog-monitorer eksporteret som JSON, og vælg derefter **Forhåndsvisning**.

### Opret monitorerne

Fjern fluebenet ved de regler, du ikke vil have, vælg under **Når en regel udløses**, hvad en udløst regel åbner, og vælg **Opret monitorer**.
:::

Hver regel bliver til en Metrics-monitor med én PromQL-forespørgsel, reglens betingelse og dens tidsvindue. Den åbner en advarsel, eller en hændelse, for hver serie, der overskrider grænsen, og løser den, når serien kommer sig. Titel og beskrivelse kommer fra reglens resumé eller besked, med seriens etiketter udfyldt. I en Grafana-regel bliver `$__rate_interval` til `240s`, som er langt nok til en metrik, der sendes én gang i minuttet.

En anomali- eller prognosemonitor fra Datadog bliver til en Metrics-monitor med OneUptimes anomali- eller prognosebetingelse, og en logmonitor fra Datadog til en Logs-monitor, der tæller de logs, dens søgning matcher.

## Sådan omdannes hvert element

| Status | Hvad den betyder |
| --- | --- |
| **Omdannet præcist** | Det læser de samme data og viser dem på samme måde. |
| **Omdannet omtrentligt** | Det oprettes, og dets noter siger, hvad der er anderledes. |
| **Ikke omdannet** | Der oprettes intet for det, og dets noter siger hvorfor. |

Optageregler, advarselsregler fra Prometheus og Grafana over logs, Datadog-widgets, der læser traces eller hændelser, Datadogs afviger- og ændringsmonitorer og dens monitorer for alt andet end metrikker og logs omdannes ikke.

## Omdan en forespørgsel med OneUptime AI

En forespørgsel, som ingen regel omdanner, viser **Omdan med OneUptime AI**, som kræver, at AI er slået til for projektet. Kun den forespørgsel, med navnene på dashboardets variabler, sendes til dit projekts [LLM-udbyder](/docs/ai/llm-provider). Svaret kontrolleres som enhver forespørgsel og vises for dig: vælg **Brug denne forespørgsel** for at bruge det. Intet oprettes, før du opretter dashboardet eller monitorerne.

## Næste skridt

:::cards
- [Dashboard-widgets](/docs/dashboards/widgets): Ændr, hvad en importeret widget viser.
- [Dashboard-variabler & filtre](/docs/dashboards/variables): De variabler, en import har oprettet.
- [Metrik-monitor](/docs/monitor/metrics-monitor): De monitorer, en import har oprettet.
- [PromQL](/docs/telemetry/promql): Det sprog, de importerede widgets og monitorer læser.
:::
