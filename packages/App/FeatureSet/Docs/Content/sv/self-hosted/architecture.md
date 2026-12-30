# Arkitektur

En egeninstallerad OneUptime består av en handfull containrar: en ingress som varje begäran kommer in genom, en app-image som gör jobbet, sonder som kör dina monitorers kontroller och datalagren. Den här sidan visar hur de hänger ihop, vad var och en gör och vilka anslutningar som korsar ditt nätverk.

```mermaid title="En egeninstallerad OneUptime"
flowchart TB
    People["Personer och<br/>webbläsare"]
    Senders["Telemetriavsändare:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenter"]
    Targets["Det du<br/>övervakar:<br/>internt<br/>och publikt"]
    subgraph Install["Ditt nätverk"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>instrumentpaneler,<br/>statussidor,<br/>API, inmatning,<br/>bakgrundsjobb"]
        Runner["Global Runner"]
        Probe["Sonder"]
        subgraph Data["Datalager"]
            direction LR
            Postgres[("PostgreSQL<br/>konfiguration,<br/>tillstånd och köer")]
            ClickHouse[("ClickHouse<br/>loggar,<br/>mätvärden,<br/>spår")]
            Valkey[("Valkey<br/>(valfri)<br/>cache, räknare<br/>och lås")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"ta jobb,<br/>skicka<br/>resultat"| App
    Probe -->|"hämta arbete,<br/>skicka<br/>resultat"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Det här visar bilden

- Personer når OneUptime genom **ingressen**, som avslutar TLS och skickar varje begäran vidare till appen: Dashboard, statussidorna, API:et och varje inmatningsslutpunkt som telemetri skickas till.
- **Appen** har sitt tillstånd och köerna för sina bakgrundsjobb i PostgreSQL, och telemetrin i ClickHouse. Dess cache, räknare och lås finns i Valkey (den BSD-licensierade forken av Redis 7.2) där en körs, och den förmedlar då även liveuppdateringarna. Helm-chartet kör en. Docker Compose gör det bara om du slår på den, och annars håller appen dem själv.
- **Sonder** kan köras i ditt kluster (rekommenderas) och/eller någon annanstans i ditt nätverk. De kan övervaka:
  - Interna/privata tjänster bakom din brandvägg.
  - Externa/publika resurser på internet.
- Sondresultat skickas till appen, köas i PostgreSQL och bearbetas av bakgrundsjobben in i dina datalager. En sond någon annanstans i ditt nätverk når appen genom ingressen, på din OneUptime-URL.
- Telemetri (mätvärden, spår, loggar och mer) tas emot av samma app och lagras i ClickHouse.

> [!NOTE]
> Om du använder en extern PostgreSQL, Valkey (eller Redis) eller ClickHouse i stället för de medföljande ansluter appen i stället till dina externa slutpunkter. Det logiska flödet förblir detsamma.

## Komponenterna

| Komponent | Docker Compose-tjänst | Helm-chart | Vad den gör |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Avslutar TLS, betjänar ditt värdnamn och dina statussidors domäner och skickar varje begäran vidare till appen. |
| App | `app` | `app` | Dashboard, statussidorna, API- och inmatningsslutpunkterna och, om du inte delar upp dem, bakgrundsjobben. |
| Worker | En del av `app` | `worker` (av som standard) | Bakgrundsjobben i egna poddar, så att tung köbearbetning aldrig konkurrerar med API-begäranden. |
| Critical worker | En del av `app` | `criticalWorker` (på från skalningsprofilen medium och uppåt) | Jourutlarmningar och eskaleringar, sondernas resultat, telemetrimonitorernas utvärderingar och nya incidenters uppföljningar, i egna poddar, så att en flod av telemetri inte kan sakta ned dem. |
| Telemetry writer | En del av `app` | `telemetryWriter` (av som standard) | En nivå med fast storlek som gör varje ClickHouse-insättning, så att insättningarna håller sig begränsade hur långt workers än skalar. |
| Sond | `probe-1` | `probes` | Kör monitorkontroller och skickar tillbaka resultaten. Varje medföljande sond är en global sond som alla projekt kan använda. |
| Browser runner | `browser-runner` | `browserRunner` för var och en av `probes` | Webbläsarna som en sond kör sina syntetiska monitorer i, bredvid sonden. Bara den sonden når den. |
| Global Runner | `global-runner` | `globalRunner` | En [global Runner](/docs/runbooks/agents#globala-runners): den kör JavaScript-stegen i alla projekt som inte väljer en egen Runner, vart och ett i en sandlåda som bara når internet, och OneUptime AI:s kodkorrigeringar i varje kodrepository som inte väljer någon. Den har sin egen nyckel och inget annat från servern. Bash-, SSH- och kubectl-steg körs på [Runners](/docs/runbooks/agents) som du installerar där de ska köras. |
| PostgreSQL | `postgres` | `postgresql`, eller `postgresOperator.cnpg` | Projekt, monitorer, incidenter, användare och alla andra inställningar och tillstånd. Bakgrundsjobbens köer. |
| ClickHouse | `clickhouse` | `clickhouse`, eller `clickhouseOperator.altinity` | Loggar, mätvärden, spår, undantag, profiler och monitorloggar. |
| Valkey | `valkey` | `valkey`, av som standard | Cachen, räknare, lås och kortlivat tillstånd som väntande push-kvitton, där en körs. Mer än en replik av appen behöver den. |
| ClamAV | `clamav` | `clamav` (av som standard) | Söker igenom filerna som folk skickar efter skadlig kod innan de sparas. Körs bara när du slår på den: `COMPOSE_PROFILES=clamav` med Docker Compose, `clamav.enabled` med Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (av som standard) | Ringer OneUptimes telefonsamtal genom ditt eget SIP-telefonsystem, med talet skapat på servern, för en installation som inte når någon telefonileverantör (se [Air-gapped SMS och samtal](/docs/self-hosted/air-gapped-sms-and-calls)). Körs bara när du slår på den: `COMPOSE_PROFILES=sip-voice-gateway` med Docker Compose, `sipVoiceGateway.enabled` med Helm. |

Alla appens roller är samma image: Docker Compose kör dem i en enda `app`-container, och Helm-chartet kan köra worker och telemetry writer som egna deployments. Hur du dimensionerar varje nivå står i [Dimensionering och kapacitetsplanering](/docs/installation/sizing).

## Bakgrundsjobben

Det mesta som OneUptime gör på egen hand körs som bakgrundsjobb, genom köer i PostgreSQL: jourutlarmningar och eskaleringar, heartbeat-kontroller, aviseringar till prenumeranter, sondresultat, arbetsflöden, runbooks och larmen som OneUptime skickar till sina huvudadministratörer om sig självt.

En server arbetar med köerna om den inte körs med `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** `app`-containern arbetar med dem. Med profilen `worker` i `docker-compose.scale.yml` anger du `DISABLE_QUEUE_WORKERS=true`, så arbetar `worker`-containrarna med dem i stället.
- **Kubernetes:** `app`-poddarna arbetar med dem. Med `worker.enabled` sätter chartet `DISABLE_QUEUE_WORKERS=true` på `app`-poddarna, och `<release>-worker`-poddarna arbetar med dem i stället.

`WORKER_QUEUES` anger vilka köer en server tar jobb från, så att jobben som larmar personer körs skilda från massan av telemetri. Från skalningsprofilen medium och uppåt kör chartet `<release>-critical-worker`-poddar, som ensamma tar jourutlarmningar och eskaleringar, sondernas resultat, telemetrimonitorernas utvärderingar och nya incidenters uppföljningar (`WORKER_QUEUES=critical`), och `app`- och `worker`-poddarna lämnar de köerna åt dem (`WORKER_QUEUES=-critical`): en flod av telemetri kan då inte sakta ned utlarmningen. På Docker Compose gör profilen `critical-worker` i `docker-compose.scale.yml` samma sak.

I Enterprise Edition visar **Admin Dashboard > OneUptime-hälsa > Bakgrundsköer** hur många arbetare som tar varje kös jobb, och vilken version var och en kör.

### När ingen server arbetar med köerna

När ingen server tar jobb från en kö väntar dess jobb och inget av dem körs, men kön ser ändå lugn ut: av varje schemalagt jobb väntar bara en körning där, nästa, så nästan inget räknas som väntande. Överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh` nämns sådana köer, som något att åtgärda när jourutlarmningar eller aviseringar finns bland dem. Där står också när en kös schemalagda jobb är mer än fem minuter sena fast en arbetare är ansluten, och när OneUptimes egna kontroller, som skickar huvudadministratörerna deras larm och kapacitetsmejl, inte har körts på 15 minuter.

Så får du en server att arbeta med köerna igen:

- **Docker Compose:** ange `DISABLE_QUEUE_WORKERS=false` i `config.env`, så att `app`-containern arbetar med dem. Eller behåll `worker`-containrarna: lägg `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` och `COMPOSE_PROFILES=worker` i `config.env`, så att `npm start` och `npm run update` behåller dem. Kör sedan `npm start`. Om `worker`-containrarna körs läser du deras logg med `npm run logs -- worker`.
- **Kubernetes:** se varför worker-poddarna inte tar några jobb:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Poddar som startar om gång på gång har ofta för lite minne: höj `worker.resources` och kör sedan `helm upgrade`.

När köerna är de som `WORKER_QUEUES=-critical` lämnar åt de kritiska arbetarna (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` och `RecordCreatedFollowUp`) nämner lösningen de kritiska arbetarna i stället. På Docker Compose kontrollerar du att `COMPOSE_PROFILES` nämner `critical-worker`, kör `npm start` och läser deras logg med `npm run logs -- critical-worker`: där säger de köernas jobb varför de misslyckas. På Kubernetes ser du på samma sätt varför `<release>-critical-worker`-poddarna inte tar några jobb, och i deras logg varför de köernas jobb misslyckas; höj `criticalWorker.resources` för poddar som startar om gång på gång. När de kritiska arbetarna hamnar efter nämner OneUptime-hälsa `CRITICAL_WORKER_REPLICAS` på Docker Compose, och `criticalWorker.keda.maxReplicas` eller `criticalWorker.replicaCount` på Kubernetes.

OneUptime räknar arbetarna i PostgreSQL, där var och en av dem var 30:e sekund meddelar att den tar jobb från en kö. När det inte kan läsas säger OneUptime det i stället för att kalla köerna felfria: överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh` nämns **Köarbetare** som en kontroll som inte kunde köras, och sidan Bakgrundsköer visar deras arbetare som okända.

### När ett schemalagt jobb stannar eller fortsätter att misslyckas

OneUptime kör ett 240-tal schemalagda jobb på de här köerna: joureskaleringar, heartbeat-kontroller, lagringsrensning, förnyelse av certifikat och, i Enterprise Edition, säkerhetskopior. Varje körning registrerar i PostgreSQL när den startade, hur lång tid den tog och hur den slutade, oavsett om du skickar OneUptimes egen telemetri någonstans. **Admin Dashboard > OneUptime-hälsa > Schemalagda jobb** listar varje jobb, i varje utgåva, med dess schema, dess senaste körning, hur den slutade och hur många körningar i rad som misslyckades.

Överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh` nämns:

- ett jobb som inte har startat under tre av sina intervall: dess nästa körning har kanske inte köats. Ett jobb på en kö som ingen server arbetar med lämnas åt den köns fynd, ovan.
- ett jobb vars tre senaste körningar misslyckades eller fick slut på tid, med dess senaste fel. En körning som misslyckas körs inte igen: jobbets nästa schemalagda körning är det nya försöket.
- ett jobb vars tre senaste körningar hoppades över eftersom dess föregående körning fortfarande pågick: en körning tar längre tid än jobbets schema tillåter, så jobbet körs mer sällan än dess schema säger.

Ett jobb som inte har startat, eller som fortsätter att misslyckas, är något att åtgärda när det är ett jour-, eskalerings- eller heartbeat-jobb, och annars värt en titt. Ett jobb som hoppas över är värt en titt. Ett jobb som dess dispatcher bara kör när det finns arbete, till exempel ett jobb som aviserar ägare, rapporteras aldrig som att det inte körs: det gör dess dispatcher. På en ny installation nämns ett jobb utan registrerad körning inte förrän tre av dess intervall har passerat.

Ett jobb som har stannat körs igen när dess nästa körning har köats: varje server som arbetar med köerna köar nästa körning av varje jobb när den startar, och köar en körning som har försvunnit på nytt inom några sekunder efter dess tid. Servern loggar varje körning som den inte kunde köa som ett fel, med `Could not queue the run of`. För att se varför ett jobb misslyckas letar du efter jobbets namn i loggen för de servrarna:

- **Docker Compose:** `npm run logs -- app`, eller `npm run logs -- worker` när `worker`-containrarna arbetar med köerna.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, eller `kubectl logs deploy/<release>-worker` när `worker.enabled` är satt.

### När bakgrundsjobb fortsätter att misslyckas

Varje bakgrundsjobb som misslyckas slutgiltigt, efter sitt sista försök, sparas i PostgreSQL per kö, med sina data, sitt senaste fel och de sista raderna det loggade, båda utan hemligheter. En kö behåller sina senaste 100 misslyckade jobb, `MonitorIngest` och `TelemetryMonitorEvaluation` sina senaste 50, och granskningsloggen fler, som beskrivs nedan. En körning som stoppar vid sin tidsgräns och returnerar inom sin respittid är inget misslyckande.

**Admin Dashboard > OneUptime-hälsa > Bakgrundsköer** listar, i varje utgåva, de bakgrundsjobb som misslyckades den senaste timmen: hur många gånger vart och ett misslyckades de senaste 15 minuterna och under timmen, när det först och senast misslyckades, och varför det senast misslyckades. Bara de misslyckade jobb som kön behåller räknas. När 10 eller fler jobb i en kö har misslyckats de senaste 15 minuterna nämns den kön, jobbet som misslyckades senast och dess fel, som värt en titt, överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh`. I Enterprise Edition visar **Admin Dashboard > OneUptime-hälsa > Bakgrundsköer** den kön som felande, och en kö med färre fel den senaste timmen med hur många. De misslyckade jobb som en kö behåller, hur gamla de än är, gör den inte längre röd.

För att se varför jobben misslyckas läser du felet som listan visar, och sedan loggen för servrarna som arbetar med köerna, med kommandona ovan: varje misslyckande loggas som `Queue job failed`, med jobbets namn. Åtgärda det som felet nämner, ofta en e-postserver, en webhook eller en annan tjänst som nekar OneUptime. När jobben slutar misslyckas sjunker antalen allteftersom timmen går.

När du har åtgärdat det kör du de misslyckade jobben igen. Varje jobb i listan har **Försök igen**, som kör varje misslyckat jobb av det en gång till, och **Kasta**, som tar bort dem med deras data när du har bekräftat. Båda gäller varje misslyckat jobb av det som kön behåller, hur gammalt det än är. I Enterprise Edition visar **Visa fel** bredvid en kö på **Bakgrundsköer** dess misslyckade jobb, med **Försök igen med alla** och **Kasta alla**. Bara en huvudadministratör kan använda dem, och **Admin Dashboard > OneUptime-hälsa > Hälsologg** registrerar varje användning: vem, vilken kö och vilket jobb, och hur många jobb. Du behöver inte längre köpanelen (`ENABLE_QUEUE_DASHBOARD`) för det här.

### När poster i granskningsloggen inte kunde sparas

En arbetare sparar varje post i granskningsloggen i ClickHouse. När ClickHouse avvisar insättningen görs nya försök med jobbet som håller posten under ungefär ett dygn. Ett jobb som fortfarande misslyckas behålls bland granskningsloggens misslyckade jobb, de senaste 10 000 av dem, hur gamla de än är: omstarter, driftsättningar och nya arbetare tar inte längre bort dem. Dess poster sparas ingen annanstans.

Så länge granskningsloggen behåller några står det överst på **OneUptime-hälsa** och i `npm run doctor`, med minst hur många poster det gäller: varje jobb håller en eller flera poster. När ClickHouse tar emot insättningar igen, till exempel när dess disk har utrymme, väljer du **Försök igen** under det fyndet på första sidan i **OneUptime-hälsa**. Varje jobb körs en gång till, och dess poster syns i granskningsloggen när en arbetare sparar dem, med tidpunkten då de sparas. I Enterprise Edition gör **Försök igen med alla** detsamma bland felen för kön `AuditLogWrite` på **Bakgrundsköer**. **Kasta** tar bort posterna för gott. Bara en huvudadministratör kan göra något av det, och **Admin Dashboard > OneUptime-hälsa > Hälsologg** registrerar varje användning.

### När en process startar om gång på gång

Varje serverprocess i OneUptime (appen, och worker, ingest och telemetry writer där de körs separat) rapporterar till Valkey var 10:e sekund: sin version, sitt minne och hur länge dess händelseloop var blockerad. **Admin Dashboard > OneUptime-hälsa > Processer** listar dem, i varje utgåva, med hur varje körning de senaste 24 timmarna slutade: stoppad, avslutad utan en ren nedstängning, kraschad, eller misslyckad start med första raden av dess fel. En misslyckad start står kvar i listan i ett dygn, så att du fortfarande kan läsa varför efter att du har åtgärdat det.

Överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh` står det när:

- en container eller pod har startat om 3 gånger eller fler på en timme efter körningar som avslutades utan en ren nedstängning, kraschade eller inte kunde starta. Från 10 gånger är det något att åtgärda. En rullande uppgradering, en utskalning och `docker compose restart` räknas inte: de stoppar varje process rent, eller startar nya poddar;
- en process använde mer än 90 % av sin containers minnesgräns i var och en av sina tre senaste rapporter, eller, från en äldre version, som kör Node.js, mer än 90 % av sin heap;
- händelseloopen i en process var blockerad i en sekund eller mer i var och en av processens tre senaste rapporter;
- ingen process i en roll har rapporterat på ett tag, och de senaste stoppade inte rent.

En körning som avslutades utan en ren nedstängning blev dödad: oftast för att den fick slut på minne, ibland på grund av en misslyckad hälsokontroll eller en förlorad nod. När den senast använde 90 % eller mer av sitt minne säger OneUptime att minnet troligen tog slut. Så ger du en process mer minne:

- **Docker Compose:** OneUptimes containrar har ingen minnesgräns, så ge servern mer minne. På en liten server slår du i stället på low-RAM-profilen: ange `ONEUPTIME_COMPOSE_OVERLAY=low-ram` och `SERVER_PRODUCTS=monitoring-and-status-pages` i `config.env` och kör sedan `npm start`. Med den profilen har varje container en minnesgräns: höj appens genom att ange `mem_limit` under `app` i `docker-compose.override.yml` och kör sedan `npm start`. Läs vad en container loggade innan den stoppade med `docker compose logs app`.
- **Kubernetes:** höj `app.resources.limits.memory` i dina värden (samma sak under `worker`, `telemetryWriter` eller `ingest` för de poddarna) och kör sedan `helm upgrade`. Läs vad en pod loggade före sin senaste omstart med `kubectl logs --previous <pod>`.

När Valkey ligger nere kan sidan inte lista processerna, och OneUptime-hälsa listar dem bland kontrollerna som inte kunde köras.

### När delar av OneUptime kör olika versioner eller inställningar

Efter en uppgradering fortsätter en del av OneUptime som inte följde med att köra den gamla versionen: en ny pod som inte kan hämta sin image låter den gamla fortsätta svara, en arbetare som är låst till en äldre tagg, en container som inte skapades om, en global sond eller Runner som du själv har startat. **Admin Dashboard > OneUptime-hälsa > Versioner** listar, i varje utgåva, den här serverns version, bygge och utgåva, varje serverprocess, varje global sond och dess repliker, varje global Runner, och versionen som PostgreSQL, ClickHouse och Valkey var och en rapporterar. En del som kör en annan version än servern markeras, med hur du uppdaterar den.

**Admin Dashboard > OneUptime-hälsa > Globala sonder** listar de globala sonderna och de globala Runnerna tillsammans, i varje utgåva: om var och en är ansluten, dess version jämfört med serverns, och när den senast sågs. En global sonds rad säger också när den ligger efter, hur många av dess repliker som rapporterar, hur många av dem som har problem, hur upptagna de är, hur många resultat de har kastat, och autoskalaren som kör dem. De fynd i OneUptime-hälsa som nämner en sond eller en Runner finns på dess rad, och vart och ett öppnar översikten, där dess lösning finns. Medan produkterna Runbooks och Kod båda är avstängda körs inget arbete på en Runner, så ingen listas.

**Admin Dashboard > OneUptime-hälsa > Globala sonder** listar, i varje utgåva, under **Sondrepliker**, varje replik av varje ansluten sond som har rapporterat de senaste 5 minuterna, med det den rapporterade: dess version, när den senast rapporterade, vad som är fel med den och sedan när den körs, hur många kontroller, syntetiska webbläsarkontroller och pollningar av nätverksenheter den kör samtidigt av hur många den får köra, resultaten som väntar på att skickas och dem den har kastat sedan den startade, dess längsta stopp, dess minne, och om den kan pinga och köra en webbläsare. Talet som ett fynd i OneUptime-hälsa gäller markeras: i rött där resultat eller kontroller gick förlorade, annars i gult. OneUptime-hälsa läser först replikerna av varje ansluten global sond, sedan replikerna av de egna sonder som rapporterade senast, upp till 200 sonder totalt, så att en global sonds fynd aldrig utelämnas där många egna sonder är anslutna.

Varje serverprocess rapporterar också vad den läser av sina egna inställningar. Överst på **OneUptime-hälsa**, i `npm run doctor` och i `HelmChart/Public/diagnose.sh` står det när:

- serverprocesser har kört olika versioner sida vid sida i mer än 10 minuter, med rollerna och värdarna på varje version. En rullande uppgradering ersätter sina poddar inom några minuter och rapporteras inte;
- en inställning som alla processer måste dela skiljer sig mellan dem i mer än 10 minuter: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` och `HTTP_PROTOCOL`, och `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` mellan processerna för app, ingest och worker. Fyndet nämner inställningen och processerna på varje sida, aldrig ett värde. Varje process jämför ett nyckelbaserat fingeravtryck, aldrig värdet eller en vanlig hash av det, och fingeravtrycken lämnar aldrig servern;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, eller en medföljande `ENCRYPTION_SECRET`, är satt i vissa processer och inte i andra, med namnen på dem, vilken process som än svarar;
- en inställning har ett ogiltigt värde i någon process, med namnen på de roller som i stället använder dess standardvärde, till exempel `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- en ansluten global sond kör en version som ligger en minor-version eller mer från serverns, efter att serverns version har körts i 10 minuter, eller dess repliker har kört olika versioner sida vid sida i 10 minuter. Förhandsversioner och testbyggen av servern jämförs inte.

Så får du alla delar på en och samma version och samma inställningar:

- **Docker Compose:** ange varje inställning en gång i `config.env`, ta bort den ur varje `docker-compose.override.yml` som anger den för en enskild tjänst, och kör `npm start`. Det skapar om varje container med versionen som `config.env` anger (`APP_TAG`). `npm run update` uppdaterar också sonderna och den Runner som Docker Compose kör.
- **Kubernetes:** ange varje inställning en gång för alla komponenter i dina värden, inte i en enskild komponents `extraEnv`, och kör `helm upgrade`. När nya poddar inte ersätter de gamla visar `kubectl rollout status deployment/<name>` och `kubectl describe pod <pod>` varför. Poddar som har kvar ett gammalt värde av en Secret som du har ändrat tar det nya när de startar om: `kubectl rollout restart deployment/<name>`.
- **En sond eller Runner som du själv har startat:** hämta `oneuptime/probe:<release>` eller `oneuptime/runner:<release>` för serverns version och starta den igen.

## Anslutningar ut från ditt nätverk

Fem anslutningar görs om du inte ändrar en inställning:

- En gång om dagen frågar appen GitHubs API (`api.github.com`) om en nyare version har kommit. Den läser också de säkerhetsmeddelanden som OneUptime har publicerat, så att dina huvudadministratörer får veta när ett av dem berör den version du kör ([Uppdaterings- och säkerhetskontroller](/docs/self-hosted/update-checks)). Du stänger av det med `updateCheck.disabled: true` i Helm-chartet, eller med `DISABLE_UPDATE_CHECK=true` i `config.env` med Docker Compose.
- En gång om dagen meddelar appen `oneuptime.com` din installations adress och vilken version den kör, så att OneUptime vet vilka installationer som fortfarande kör en version med ett säkerhetsproblem. Inget om dina användare, projekt eller övervakningsdata skickas. Du stänger av det med `instanceCheckIn.disabled: true` i Helm-chartet, eller med `DISABLE_INSTANCE_CHECK_IN=true` i `config.env` med Docker Compose.
- Registrerar sig någon med ”Meddela mig om säkerhetsuppdateringar och nya versioner” markerad, som den är från början, skickas personens namn och e-post, eventuellt företag och telefonnummer samt din installations adress och version till `oneuptime.com`. Avmarkera den i ett nätverk utan internetåtkomst. När det dagliga anropet ovan är avstängt visar formuläret inte längre rutan, och inget skickas.
- På Kubernetes faller sonder tillbaka på de publika resolvrarna `8.8.8.8` och `1.1.1.1` efter klustrets egen DNS. Sätt `dnsConfig.nameservers` till `[]` för att hålla alla uppslag på din egen DNS.
- Varje sond frågar google.com, facebook.com, microsoft.com, youtube.com och apple.com om den fortfarande når internet: när den startar, var tionde minut och efter en misslyckad kontroll av en offentlig adress ([När en sond förlorar sin internetåtkomst](/docs/probe/custom-probe#när-en-sond-förlorar-sin-internetåtkomst)). Du stänger av det med `probes.<name>.internetAccessCheckEnabled: false` i Helm-chartet, eller med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` i `config.env` med Docker Compose.

Allt annat ansluter bara utåt när du slår på det, och var och en har en sida som anger exakt vilka adresser som ska tillåtas:

| Utgående anslutning | Används till | Läs mer |
| --- | --- | --- |
| E-post (SMTP, eller SendGrids API) | Aviseringar och inbjudningar | [SMTP](/docs/emails/smtp) |
| Twilio | SMS och telefonsamtal | [Twilio-integration](/docs/self-hosted/twilio-integration) |
| OneUptimes push-relä, Expo eller push-servern för en telefon utan Google | Mobila push-aviseringar | [Push-aviseringar](/docs/self-hosted/push-notifications) |
| Slack och Microsoft Teams | Aviseringar och åtgärder i arbetsytan | [Slack-integration](/docs/self-hosted/slack-integration) |
| En LLM-leverantör, som OpenAI, Anthropic, Microsoft Foundry eller en modell du kör själv | OneUptime AI | [LLM-leverantörer](/docs/ai/llm-provider) |
| `oneuptime.com` | Aktivera en Enterprise-licens online | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Certifikat som OneUptime själv beställer: för installationens adress med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet) och för statussidors egna domäner | [Statussidors certifikat](/docs/status-pages/branding-and-domains#ssl-certifikat) |
| Utfärdaren av ett certifikat, på adressen som certifikatet anger | Fråga om den har återkallat certifikatet för en `https`-adress som en av dina monitorer kontrollerar | [Övervakning av SSL-certifikat](/docs/monitor/ssl-certificate-monitor) |
| ClamAV:s signaturuppdateringar, från `database.clamav.net` | Skanning efter skadlig kod i filer som skickas, när du slår på den ClamAV som följer med OneUptime | [Skanning efter skadlig kod](/docs/forms/sharing-and-security#skanning-efter-skadlig-kod) |
| Heartbeat-URL:en som du anger, till exempel den för en monitor för inkommande förfrågningar på OneUptime Cloud | Meddela någon utanför OneUptime när det, dess databaser eller dess arbetare stannar | [Övervaka OneUptime utifrån](/docs/installation/docker-compose#övervaka-oneuptime-utifrån) |

Anslutningar åt andra hållet – SendGrid som levererar inkommande e-post, Slack och Microsoft Teams som anropar tillbaka – kräver att ingressen går att nå från internet. Vilka privata adresser appen och sonderna får nå bestämmer du: se [Åtkomst till privat nätverk](/docs/self-hosted/private-network-access).

OneUptimes logotyp finns inuti varje e-postmeddelande som OneUptime skickar, så den visas även i ett nätverk utan internetåtkomst, och när ett meddelande öppnas efterfrågas ingenting från någon annan värd. En logotyp som du laddar upp själv finns också inuti meddelandet: din egen logotyp när den är en PNG, JPEG eller GIF, och en statussidas logotyp när den är en PNG, JPEG, GIF, WebP eller SVG, som OneUptime gör om till en bild i storlek med meddelandets sidhuvud. Alla andra bilder som du laddar upp visas från din OneUptime-URL, som de som läser meddelandena måste kunna nå, och detsamma gäller en statussidas SVG-logotyp vars ord är text och inte former.

## Nästa steg

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installera alla komponenter på en maskin.
- [Dimensionering och kapacitetsplanering](/docs/installation/sizing): Hur mycket CPU, minne och disk varje nivå behöver.
- [Egna sonder](/docs/probe/custom-probe): Kör en sond i ett annat nätverk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Vad Enterprise-images lägger till och hur licensiering fungerar.
:::
