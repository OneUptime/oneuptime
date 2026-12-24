# När OneUptime inte tar emot data

Medan OneUptime startar om, uppgraderas eller betar av en eftersläpning kan inget av det som dina agenter, collectors, sonder och heartbeat-avsändare skickar nå dina monitorer. OneUptime registrerar när det händer och räknar aldrig den tiden mot en server, en värd eller någon annan resurs: tiden övervakades inte, så den är inte driftstopp.

## Så fungerar det

Varje OneUptime-process som tar emot data registrerar var 30:e sekund att den tar emot, så länge den når databaserna där den lagrar data. OneUptime utelämnar tre sorters tid:

- Ingen mottagning: ingen process har registrerat något på mer än 90 sekunder. OneUptime var stoppat, startade om, uppgraderades eller nådde inte en av sina databaser.
- Återanslutning: de första 2 minuterna efter att OneUptime tar emot igen, medan agenter ansluter på nytt och skickar det de har hållit kvar.
- Ikapphämtning: så länge kön med data som väntar på bearbetning ligger mer än en minut efter, tiden sedan de äldsta data som fortfarande väntar i den. För monitorer som läser telemetri räknas data som väntar på att sparas på samma sätt, oavsett vilken server de väntar på.

```mermaid title="Tid som OneUptime utelämnar"
flowchart TB
    receiving["Tar emot"] -->|"ingen registrering på 90 sekunder"| down["Ingen mottagning"]
    down -->|"en process registrerar igen"| grace["Återanslutning i 2 minuter"]
    grace --> again["Tar emot"]
```

Några behöver längre tid än dessa 2 minuter för att rapportera igen, så OneUptime väntar på dem innan de räknas som tysta:

- En infrastrukturagent från en version före 18.8.0 kan göra en paus på 5 minuter innan den försöker igen. Dess server räknas som offline tidigast 6 minuter efter att OneUptime tar emot igen. Detsamma gäller en sond från en sådan version som startades under avbrottet.
- Ett cron-jobb, eller något annat som skickar enligt ett schema, skickar inget två gånger. Det som skickades under avbrottet är förlorat, och nästa kommer när det är dags. Monitorer för inkommande förfrågningar och inkommande e-post väntar på det lika länge till som inget hade kommit när OneUptime var tillbaka, men inte längre än minuterna i sina kriterier, och högst en timme.

Det som redan hade varit tyst för länge före avbrottet väntar OneUptime inte på.

En omstart som tar mindre än 90 sekunder är inget avbrott: collectors skickar igen det de inte kunde leverera.

## Vad som ändras under den tiden

| Var | Vad OneUptime gör |
| --- | --- |
| Server- / VM-monitorer | Filtret **Är online** räknar bara de minuter då OneUptime tog emot: som standard är en server offline efter 3 minuters tystnad som OneUptime kunde ha hört. |
| Monitorer för inkommande förfrågningar och inkommande e-post | **Mottaget inom (minuter)** och **Inte mottaget inom (minuter)** räknar bara de minuter då OneUptime tog emot. När ett sådant kriterium uppfylls anger orsaken hur många av minuterna som utelämnades. |
| Värd-, Kubernetes-, Docker-, metrik-, logg- och trace-monitorer och de andra monitorerna som läser telemetri | En kontroll vars fönster innehåller tid utan mottagning väntar tills den tiden har lämnat fönstret, och aldrig längre än 15 minuter efter att den tog slut. Till dess ändras ingenting: ingen statusändring, och ingen incident eller larm öppnas eller löses. Så länge OneUptime ligger efter läser en kontroll fram till de äldsta data som fortfarande väntar i stället för fram till nu. |
| Filter med **Utvärdera dessa kriterier över en tidsperiod** | När resultaten av tidigare kontroller har väntat i mer än en minut på att sparas bedöms inte ett sådant filter: det öppnar och löser ingenting. Filter på den senaste kontrollen bedöms som alltid. |
| Värdar, kluster och resten av inventariet | En resurs blir **Frånkopplad** först när dess tystnadströskel, 15 minuter för de flesta, har passerat medan OneUptime tog emot. |
| Sonder och AI-agenter | Blir **Frånkopplad** efter 3 minuters tystnad medan OneUptime tog emot. |
| **Tillgänglighet**-diagram för värdar, Docker- och Podman-värdar och Kubernetes-kluster | Tiden skuggas som **Inte övervakad**, och linjen bryts där i stället för att falla till nere. Uptime-märket utelämnar den tiden; ett intervall med data räknas fortfarande som uppe. |
| Uptime på statussidor och SLO:er | Båda beräknas från monitorstatusar: utan falsk statusändring inget falskt driftstopp. |

> [!NOTE]
> Att utelämna tid är inte att fylla i den. En resurs visas aldrig som uppe för tid då OneUptime inte kunde höra den: den tiden bedöms helt enkelt inte. Så snart OneUptime tar emot igen bedöms en resurs som verkligen är nere från och med då utifrån vad den skickar, eller inte skickar.

## Självhostade installationer

### Vid start

Medan en OneUptime-process startar svarar den på varje förfrågan utom sina statuskontroller med `503 Service Unavailable` och `Retry-After: 5`, och en webbläsare får en sida som laddar om sig själv. OpenTelemetry-collectors och -SDK:er skickar en sådan förfrågan igen i stället för att kasta data. `/status/ready` misslyckas tills processen är redo, så Kubernetes skickar ingen trafik till den innan dess.

### Worker-repliker

En process registrerar bara att OneUptime tar emot när inkommande trafik kan nå den. Om du kör repliker som bara bearbetar köer, utan ingress framför, ställer du in `RECEIVES_INGRESS_TRAFFIC` på `false` för dem. Annars fortsätter de att registrera medan alla repliker som tar emot trafik är nere, och det avbrottet räknas åter mot dina resurser. Helm-diagrammet ställer redan in det på sina worker-poddar, och en enda OneUptime-container behöver ingenting.

```yaml title="Worker-container"
env:
  - name: RECEIVES_INGRESS_TRAFFIC
    value: "false"
```

### Vad som registreras

OneUptime börjar föra den här registreringen när du uppgraderar till en version som har den; tid före det bedöms som alltid. Så länge ingen process registrerar att den tar emot behandlas tiden sedan den senaste registreringen som ett avbrott i högst en timme; därefter räknas tystnad igen, så att en registrering som inte längre skrivs inte länge kan dölja ett avbrott hos dina resurser. När OneUptime startar efter en längre frånvaro börjar timmen med starten, så att de första kontrollerna inte kallar något offline för den tid det självt var borta. Registreringar sparas i 400 dagar. Så länge OneUptime inte kan läsa dem kallar det ingenting tyst eller offline, och serverns logg säger varför.

Data som väntar har en liknande gräns. Kön räknas så länge OneUptime arbetar med den. Telemetri som väntar på att sparas räknas i en timme, och i ytterligare en timme när ClickHouse tar emot den igen. Därefter bedömer monitorer utan det som fortfarande väntar, så att en kö eller databas som har fastnat inte länge kan tysta dem, och serverns logg säger när de inte längre väntar på telemetri.

OneUptime registrerar också telemetri som den tog emot och sedan förlorade, eftersom ClickHouse avvisade den tills OneUptime gav upp. Den tiden utelämnas som resten. Versioner före 18.8.0 höll mottagen telemetri och köade jobb i Valkey, så deras registreringar kan också säga att telemetri väntade där för länge, att Valkey förlorade det den höll, med köerna som hade jobb då, eller att ett projekts scrub-regler inte kunde läsas. OneUptime-hälsa i administratörspanelen visar båda registreringarna för den senaste veckan, varje gång med när den började och slutade, hur länge den varade och varför. Dess lista över det som kräver uppmärksamhet, `npm run doctor` och `diagnose.sh` nämner var och en i ett dygn efteråt, och supportpaketet innehåller den senaste månaden av båda.

## Nästa steg

:::cards
- [Värdövervakning](/docs/monitor/host-monitor): Larma på en värds mätvärden.
- [Server- / VM-övervakning](/docs/monitor/server-monitor): Få veta när en servers agent slutar rapportera.
- [Övervakning av inkommande förfrågningar](/docs/monitor/incoming-request-monitor): Gör ett heartbeat till ett dödmansgrepp.
- [Uppgradering](/docs/installation/upgrading): Uppgradera en självhostad installation.
:::
