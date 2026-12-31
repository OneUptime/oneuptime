# Importeren uit Grafana en Datadog

Haal een dashboard dat u in Grafana of Datadog hebt gebouwd, of de waarschuwingsregels die u voor Prometheus, Grafana of Datadog hebt geschreven, naar OneUptime. U plakt of uploadt het bestand, ziet wat elk paneel en elke regel wordt, en pas dan maakt u het dashboard of de monitoren aan.

:::cards
- [Een dashboard importeren](#een-dashboard-importeren): Het JSON-model van een Grafana-dashboard, of de export van een Datadog-dashboard.
- [Waarschuwingsregels importeren](#waarschuwingsregels-importeren): Prometheus-regelbestanden, Grafana-waarschuwingsregels en Datadog-monitoren.
- [Hoe elk onderdeel wordt omgezet](#hoe-elk-onderdeel-wordt-omgezet): Precies, bij benadering of helemaal niet, en waarom.
- [Een query omzetten met OneUptime AI](#een-query-omzetten-met-oneuptime-ai): Voor een query die geen regel omzet.
:::

## Hoe een import werkt

OneUptime leest het bestand in uw browser en zet elk paneel, elke widget, elke variabele en elke regel apart om. Het voorbeeld toont ze allemaal met wat elk wordt. Er wordt niets aangemaakt voordat u ervoor kiest, en dan wordt het aangemaakt met uw eigen rechten, zoals de dashboard- en monitorformulieren het aanmaken.

```mermaid title="Van een bestand naar een dashboard of monitors"
flowchart TB
    F["De export van een<br/>dashboard, of<br/>waarschuwingsregels"] --> R["Gelezen in uw browser"]
    R --> P["Het voorbeeld: elk<br/>onderdeel en wat<br/>het wordt"]
    P --> A["OneUptime AI, als u het<br/>vraagt: één query<br/>tegelijk"]
    A --> P
    P --> C["Een dashboard, of<br/>monitoren"]
```

## Voordat u begint

- De geïmporteerde widgets en monitoren lezen de eigen metrics en logs van dit project. Stuur ze met OpenTelemetry of de Datadog Agent, of met Prometheus remote write voor metrics en de push-API van Loki voor logs, en ze houden de namen die ze daar hebben.
- Een dashboard importeren vraagt een rol die dashboards mag aanmaken, en waarschuwingsregels importeren een rol die monitoren mag aanmaken.
- Een bestand mag tot 10 MB groot zijn, en tot 500 van zijn panelen of regels worden gelezen.

## Een dashboard importeren

:::steps
### De dashboardimport openen

Open **Producten → Dashboards** en daarna **Meer opties → Importeren uit Grafana of Datadog**.

### Het dashboard plakken

Kopieer in Grafana het JSON-model uit de instellingen van het dashboard. Exporteer in Datadog de JSON van het dashboard. Plak het, of kies **Een bestand uploaden**, en kies daarna **Voorbeeld**.

### Het dashboard aanmaken

Controleer wat elk paneel en elke variabele wordt, geef het dashboard een naam en kies **Dashboard aanmaken**. Het nieuwe dashboard gaat open.
:::

De PromQL van Grafana blijft zoals hij geschreven is: OneUptime vult `$__interval`, `$__rate_interval` en `$__range` in zoals Grafana dat doet, en een variabele op All past op elke waarde. Vanaf 19.1.0 richt `$__rate_interval` zich naar hoe vaak een metric wordt verstuurd, wat Grafana verteld moet worden: het kijkt minstens één minuut terug voor een metric die elke 15 seconden wordt verstuurd, en minstens vier minuten voor een die één keer per minuut wordt verstuurd.

Een Datadog-query wordt PromQL over de metrics die de Datadog Agent heeft gestuurd: `avg:system.cpu.user{host:web-1}` leest `system_cpu_user{resource_host_name="web-1"}`, en `.as_count()` maakt van een telling die de Agent als rate stuurde weer het aantal dat in elk interval is geteld. Een Datadog-widget die logs opsomt, wordt een **Logstroom**, en een tijdreeks die ze telt een **Logboekgrafiek**, allebei over de logs die de Datadog Agent heeft gestuurd en gefilterd met de zoekopdracht van Datadog.

## Waarschuwingsregels importeren

:::steps
### De waarschuwingsimport openen

Open **Producten → Monitoren** en daarna **Meer opties → Waarschuwingen importeren**.

### De regels plakken

Plak een Prometheus-regelbestand of een PrometheusRule-resource, de export van de waarschuwingsregels uit Grafana, of als JSON geëxporteerde Datadog-monitoren, en kies daarna **Voorbeeld**.

### De monitoren aanmaken

Vink elke regel uit die u niet wilt, kies onder **Als een regel afgaat** wat een afgaande regel opent, en kies **Monitoren aanmaken**.
:::

Elke regel wordt een Metrics-monitor met één PromQL-query, de voorwaarde van de regel en zijn venster. Hij opent een waarschuwing, of een incident, voor elke reeks die de drempel overschrijdt, en lost die op als de reeks herstelt. Titel en beschrijving komen uit de samenvatting of het bericht van de regel, met de labels van de reeks ingevuld. In een Grafana-regel wordt `$__rate_interval` `240s`, lang genoeg voor een metric die één keer per minuut wordt verstuurd.

Een anomalie- of voorspellingsmonitor van Datadog wordt een Metrics-monitor met de anomalie- of voorspellingsvoorwaarde van OneUptime, en een logmonitor van Datadog een Logs-monitor die de logs telt waarop zijn zoekopdracht past.

## Hoe elk onderdeel wordt omgezet

| Status | Wat hij betekent |
| --- | --- |
| **Precies omgezet** | Het leest dezelfde gegevens en toont ze op dezelfde manier. |
| **Bij benadering omgezet** | Het wordt aangemaakt, en de notities zeggen wat anders is. |
| **Niet omgezet** | Er wordt niets voor aangemaakt, en de notities zeggen waarom. |

Opnameregels, waarschuwingsregels van Prometheus en Grafana over logs, Datadog-widgets die traces of gebeurtenissen lezen, de uitschieter- en wijzigingsmonitoren van Datadog en zijn monitoren van alles behalve metrics en logs worden niet omgezet.

## Een query omzetten met OneUptime AI

Een query die geen regel omzet, toont **Omzetten met OneUptime AI**, waarvoor AI voor het project aan moet staan. Alleen die query, met de namen van de variabelen van het dashboard, gaat naar de [LLM-provider](/docs/ai/llm-provider) van uw project. Het antwoord wordt gecontroleerd zoals elke query en aan u getoond: kies **Deze query gebruiken** om het te gebruiken. Er wordt niets aangemaakt totdat u het dashboard of de monitoren aanmaakt.

## Volgende stappen

:::cards
- [Dashboard-widgets](/docs/dashboards/widgets): Wijzig wat een geïmporteerde widget toont.
- [Dashboard-variabelen en filters](/docs/dashboards/variables): De variabelen die een import heeft aangemaakt.
- [Metrics-monitor](/docs/monitor/metrics-monitor): De monitoren die een import heeft aangemaakt.
- [PromQL](/docs/telemetry/promql): De taal die de geïmporteerde widgets en monitoren lezen.
:::
