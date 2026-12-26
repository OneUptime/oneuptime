# Als OneUptime geen gegevens ontvangt

Terwijl OneUptime opnieuw start, wordt geüpgraded of een achterstand wegwerkt, kan niets van wat uw agents, collectors, sondes en heartbeat-afzenders sturen uw monitoren bereiken. OneUptime legt vast wanneer dat gebeurt en rekent die tijd nooit aan een server, een host of een andere resource toe: die tijd is niet bewaakt, dus het is geen downtime.

## Hoe het werkt

Elk OneUptime-proces dat gegevens binnenkrijgt, legt elke 30 seconden vast dat het ontvangt, zolang het de databases kan bereiken waarin het gegevens bewaart. OneUptime laat drie soorten tijd buiten beschouwing:

- Geen ontvangst: geen enkel proces heeft langer dan 90 seconden iets vastgelegd. OneUptime was gestopt, werd herstart of geüpgraded, of kon een van zijn databases niet bereiken.
- Opnieuw verbinden: de eerste 2 minuten nadat OneUptime weer ontvangt, terwijl agents opnieuw verbinden en versturen wat ze hebben bewaard.
- Inhalen: zolang de wachtrij met nog te verwerken gegevens meer dan een minuut achterloopt, de tijd sinds de oudste gegevens die er nog in wachten. Voor monitoren die telemetrie lezen, tellen gegevens die nog moeten worden opgeslagen op dezelfde manier, op welke server ze ook wachten.

```mermaid title="Tijd die OneUptime buiten beschouwing laat"
flowchart TB
    receiving["Ontvangen"] -->|"90 seconden niets vastgelegd"| down["Geen ontvangst"]
    down -->|"een proces legt weer vast"| grace["2 minuten opnieuw verbinden"]
    grace --> again["Ontvangen"]
```

Sommige hebben langer nodig dan deze 2 minuten om weer iets te melden. OneUptime wacht op ze voordat ze als stil gelden:

- Een infrastructuuragent uit een release vóór 18.8.0 kan 5 minuten pauzeren voordat hij het opnieuw probeert. Zijn server geldt op zijn vroegst 6 minuten nadat OneUptime weer ontvangt als offline. Hetzelfde geldt voor een sonde uit zo'n release die tijdens de onderbreking is gestart.
- Een cronjob, of iets anders dat volgens een schema verstuurt, verstuurt niets twee keer. Wat tijdens de onderbreking is verstuurd, is verloren, en het volgende komt wanneer het tijd is. Monitoren voor inkomende verzoeken en inkomende e-mail wachten daar nog eens zo lang op als er niets was gekomen toen OneUptime terug was, maar niet langer dan de minuten in hun criteria, en hooguit een uur.

Op wat vóór de onderbreking al te lang stil was, wordt niet gewacht.

Een herstart die korter duurt dan 90 seconden is geen onderbreking: collectors sturen opnieuw wat ze niet konden afleveren.

## Wat er in die tijd verandert

| Waar | Wat OneUptime doet |
| --- | --- |
| Server- / VM-monitoren | Het filter **Is online** telt alleen de minuten waarin OneUptime ontving: standaard is een server offline na 3 minuten stilte die OneUptime had kunnen horen. |
| Monitoren voor inkomende verzoeken en inkomende e-mail | **Ontvangen in minuten** en **Niet ontvangen in minuten** tellen alleen de minuten waarin OneUptime ontving. Wanneer zo'n criterium is vervuld, vermeldt de reden hoeveel van die minuten buiten beschouwing bleven. |
| Host-, Kubernetes-, Docker-, metriek-, log- en trace-monitoren en de andere monitoren die telemetrie lezen | Een controle waarvan het venster tijd zonder ontvangst bevat, wacht tot die tijd het venster heeft verlaten, en nooit langer dan 15 minuten nadat die eindigde. Tot dan verandert er niets: geen statuswijziging, en geen incident of waarschuwing wordt geopend of opgelost. Zolang OneUptime achterloopt, leest een controle tot de oudste gegevens die nog wachten in plaats van tot nu. |
| Filters met **Evalueer deze criteria over een bepaalde periode** | Wachten de resultaten van eerdere controles langer dan een minuut om te worden opgeslagen, dan wordt zo'n filter niet beoordeeld: het opent niets en lost niets op. Filters op de laatste controle worden beoordeeld zoals altijd. |
| Hosts, clusters en de rest van de inventaris | Een resource krijgt pas **Verbinding verbroken** nadat de stiltedrempel, voor de meeste 15 minuten, is verstreken terwijl OneUptime ontving. |
| Sondes en AI-agenten | Krijgen **Verbinding verbroken** na 3 minuten stilte terwijl OneUptime ontving. |
| **Beschikbaarheid**-grafieken van hosts, Docker- en Podman-hosts en Kubernetes-clusters | Die tijd wordt gearceerd als **Niet bewaakt**, en de lijn wordt daar onderbroken in plaats van naar down te zakken. De uptime-badge laat die tijd buiten beschouwing; een interval met gegevens telt nog steeds als up. |
| Uptime op statuspagina's en SLO's | Beide worden berekend uit monitorstatussen: zonder valse statuswijziging geen valse downtime. |

> [!NOTE]
> Tijd buiten beschouwing laten is niet hetzelfde als die invullen. Een resource wordt nooit als up getoond voor tijd waarin OneUptime haar niet kon horen: die tijd wordt gewoon niet beoordeeld. Zodra OneUptime weer ontvangt, wordt een resource die echt down is vanaf dat moment beoordeeld op wat ze stuurt, of niet stuurt.

## Zelf gehoste installaties

### Bij het opstarten

Terwijl een OneUptime-proces opstart, beantwoordt het elk verzoek behalve zijn statuscontroles met `503 Service Unavailable` en `Retry-After: 5`, en een browser krijgt een pagina die zichzelf herlaadt. OpenTelemetry-collectors en -SDK's sturen zo'n verzoek opnieuw in plaats van de gegevens te laten vallen. `/status/ready` faalt tot het proces gereed is, zodat Kubernetes het daarvoor geen verkeer stuurt.

### Worker-replica's

Een proces legt alleen vast dat OneUptime ontvangt als inkomend verkeer het kan bereiken. Als u replica's draait die alleen wachtrijen verwerken, zonder ingress ervoor, zet `RECEIVES_INGRESS_TRAFFIC` daar dan op `false`. Anders blijven ze vastleggen terwijl alle replica's die verkeer aannemen down zijn, en telt die storing weer mee tegen uw resources. De Helm-chart zet dit al op zijn worker-pods, en een enkele OneUptime-container heeft niets nodig.

```yaml title="Worker-container"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Wat er wordt vastgelegd

OneUptime begint deze registratie bij te houden wanneer u upgradet naar een versie die haar bevat; tijd daarvoor wordt beoordeeld zoals altijd. Zolang geen proces vastlegt dat het ontvangt, geldt de tijd sinds de laatste registratie hooguit een uur als onderbreking; daarna telt stilte weer, zodat een registratie die niet meer wordt geschreven een storing van uw resources niet lang kan verbergen. Start OneUptime na een langere afwezigheid, dan begint het uur bij de start, zodat de eerste controles niets offline noemen om de tijd dat het zelf weg was. Registraties worden 400 dagen bewaard. Zolang OneUptime ze niet kan lezen, noemt het niets stil of offline, en het log van de server zegt waarom.

Voor gegevens die wachten geldt een vergelijkbare grens. De wachtrij telt zolang OneUptime eraan werkt. Telemetrie die nog moet worden opgeslagen, telt een uur, en nog een uur zodra ClickHouse haar weer aanneemt. Daarna oordelen monitoren zonder wat nog wacht, zodat een wachtrij of database die vastzit ze niet lang stil kan houden, en het log van de server zegt wanneer ze niet langer op telemetrie wachten.

OneUptime legt ook telemetrie vast die het accepteerde en daarna verloor, omdat ClickHouse die weigerde tot OneUptime het opgaf. Ook die tijd wordt buiten beschouwing gelaten. Releases vóór 18.8.0 bewaarden geaccepteerde telemetrie en taken in de wachtrij in Valkey, dus hun registraties kunnen ook zeggen dat telemetrie daar te lang wachtte, dat Valkey verloor wat hij vasthield, met de wachtrijen die toen taken bevatten, of dat de opschoonregels van een project niet konden worden gelezen. OneUptime-gezondheid in het Admin Dashboard toont beide registraties van de afgelopen week, elk voorval met wanneer het begon en eindigde, hoe lang het duurde en waarom. De lijst van wat aandacht nodig heeft, `npm run doctor` en `diagnose.sh` noemen elk voorval tot een dag erna, en het ondersteuningspakket bevat de laatste maand van beide.

## Volgende stappen

:::cards
- [Host-monitor](/docs/monitor/host-monitor): Waarschuwen op de metrieken van een host.
- [Server- / VM-monitor](/docs/monitor/server-monitor): Weten wanneer de agent van een server stopt met rapporteren.
- [Inkomende-verzoek-monitor](/docs/monitor/incoming-request-monitor): Een heartbeat in een dodemansknop veranderen.
- [Upgraden](/docs/installation/upgrading): Een zelf gehoste installatie upgraden.
:::
