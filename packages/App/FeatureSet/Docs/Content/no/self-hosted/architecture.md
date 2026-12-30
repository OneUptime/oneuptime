# Arkitektur

En selvhostet OneUptime-installasjon er en håndfull containere: én ingress som hver forespørsel kommer inn gjennom, ett app-image som gjør jobben, sonder som kjører kontrollene til monitorene dine, og datalagrene. Denne siden viser hvordan de henger sammen, hva hver del gjør, og hvilke tilkoblinger som krysser nettverket ditt.

```mermaid title="En selvhostet OneUptime-installasjon"
flowchart TB
    People["Personer og<br/>nettlesere"]
    Senders["Telemetriavsendere:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agenter"]
    Targets["Det du<br/>overvåker:<br/>internt og<br/>offentlig"]
    subgraph Install["Nettverket ditt"]
        direction TB
        Ingress["Ingress<br/>(Nginx, TLS)"]
        App["App<br/>dashbord,<br/>statussider,<br/>API, inntak,<br/>bakgrunnsjobber"]
        Runner["Global Runner"]
        Probe["Sonder"]
        subgraph Data["Datalagre"]
            direction LR
            Postgres[("PostgreSQL<br/>konfigurasjon,<br/>tilstand og køer")]
            ClickHouse[("ClickHouse<br/>logger,<br/>målinger,<br/>traces")]
            Valkey[("Valkey<br/>(valgfri)<br/>hurtigbuffer,<br/>tellere og låser")]
        end
    end
    People -->|"HTTPS"| Ingress
    Senders -->|"OTLP, HTTPS"| Ingress
    Ingress --> App
    Runner -->|"ta jobber,<br/>sende resultater"| App
    Probe -->|"hente arbeid,<br/>sende resultater"| App
    Probe -->|"HTTP, TCP, ping,<br/>DNS, SNMP"| Targets
    App --> Postgres
    App --> ClickHouse
    App --> Valkey
    Targets ~~~ Probe
```

## Hva dette viser

- Personer når OneUptime gjennom **ingress**, som avslutter TLS og sender hver forespørsel videre til appen: Dashboard, statussidene, API-et og hvert inntaksendepunkt som telemetri sendes til.
- **Appen** har tilstanden sin og køene til bakgrunnsjobbene i PostgreSQL, og telemetrien i ClickHouse. Hurtigbufferen, tellerne og låsene ligger i Valkey (den BSD-lisensierte forken av Redis 7.2) der en kjører, og den formidler da også sanntidsoppdateringene. Helm-chartet kjører en. Docker Compose gjør det bare hvis du slår den på, og ellers holder appen dem selv.
- **Sonder** kan kjøre inne i klyngen din (anbefalt) og/eller andre steder i nettverket ditt. De kan overvåke:
  - Interne/private tjenester bak brannmuren din.
  - Eksterne/offentlige ressurser på internett.
- Sonderesultater sendes til appen, legges i kø i PostgreSQL og behandles av bakgrunnsjobbene inn i datalagrene dine. En sonde et annet sted i nettverket ditt når appen gjennom ingress, på OneUptime-URL-en din.
- Telemetri (målinger, traces, logger og mer) tas inn av den samme appen og lagres i ClickHouse.

> [!NOTE]
> Hvis du bruker ekstern PostgreSQL, Valkey (eller Redis) eller ClickHouse i stedet for de medfølgende, kobler appen seg til de eksterne endepunktene dine i stedet. Den logiske flyten forblir den samme.

## Komponentene

| Komponent | Docker Compose-tjeneste | Helm-chart | Hva den gjør |
| --- | --- | --- | --- |
| Ingress | `ingress` | `nginx` | Avslutter TLS, betjener vertsnavnet ditt og domenene til statussidene dine, og sender hver forespørsel videre til appen. |
| App | `app` | `app` | Dashboard, statussidene, API- og inntaksendepunktene og, med mindre du skiller dem ut, bakgrunnsjobbene. |
| Worker | En del av `app` | `worker` (av som standard) | Bakgrunnsjobbene i egne pods, slik at tung købehandling aldri konkurrerer med API-forespørsler. |
| Critical worker | En del av `app` | `criticalWorker` (på fra skaleringsprofilen medium og oppover) | Vakttilkallinger og eskaleringer, resultatene fra sondene, evalueringene til telemetrimonitorene og oppfølgingen av nye hendelser, i egne pods, slik at en flom av telemetri ikke kan forsinke dem. |
| Telemetry writer | En del av `app` | `telemetryWriter` (av som standard) | Et lag med fast størrelse som gjør hver ClickHouse-innsetting, slik at innsettingene holder seg begrenset uansett hvor langt workerne skalerer. |
| Probe | `probe-1` | `probes` | Kjører monitorkontroller og sender resultatene tilbake. Hver medfølgende sonde er en global sonde som alle prosjekter kan bruke. |
| Browser runner | `browser-runner` | `browserRunner` for hver av `probes` | Nettleserne en sonde kjører de syntetiske monitorene sine i, ved siden av sonden. Bare den sonden når den. |
| Global Runner | `global-runner` | `globalRunner` | En [global Runner](/docs/runbooks/agents#globale-runnere): den kjører JavaScript-trinnene til alle prosjekter som ikke velger sin egen Runner, hvert i en sandkasse som bare når internett, og koderettingene til OneUptime AI i hvert koderepositorium som ikke velger noen. Den har sin egen nøkkel og ingenting annet fra serveren. Bash-, SSH- og kubectl-trinn kjører på [Runnere](/docs/runbooks/agents) som du installerer der de skal kjøre. |
| PostgreSQL | `postgres` | `postgresql`, eller `postgresOperator.cnpg` | Prosjekter, monitorer, hendelser, brukere og alle andre innstillinger og tilstander. Køene til bakgrunnsjobbene. |
| ClickHouse | `clickhouse` | `clickhouse`, eller `clickhouseOperator.altinity` | Logger, målinger, traces, unntak, profiler og monitorlogger. |
| Valkey | `valkey` | `valkey`, av som standard | Hurtigbufferen, tellere, låser og kortvarig tilstand som ventende push-kvitteringer, der en kjører. Mer enn én replika av appen trenger den. |
| ClamAV | `clamav` | `clamav` (av som standard) | Skanner filene folk sender for skadevare før de lagres. Kjører bare når du slår den på: `COMPOSE_PROFILES=clamav` med Docker Compose, `clamav.enabled` med Helm. |
| SIP Voice Gateway | `sip-voice-gateway` | `sipVoiceGateway` (av som standard) | Ringer OneUptimes telefonsamtaler gjennom ditt eget SIP-telefonsystem, med talen laget på serveren, for en installasjon som ikke når noen telefonileverandør (se [Air-gapped SMS og anrop](/docs/self-hosted/air-gapped-sms-and-calls)). Kjører bare når du slår den på: `COMPOSE_PROFILES=sip-voice-gateway` med Docker Compose, `sipVoiceGateway.enabled` med Helm. |

Alle rollene til appen er det samme imaget: Docker Compose kjører dem i én `app`-container, og Helm-chartet kan kjøre worker og telemetry writer som egne deployments. Hvordan du dimensjonerer hvert lag, står i [Dimensjonering og kapasitetsplanlegging](/docs/installation/sizing).

## Bakgrunnsjobbene

Det meste av det OneUptime gjør på egen hånd, kjører som bakgrunnsjobber, gjennom køer i PostgreSQL: vakttilkallinger og eskaleringer, heartbeat-sjekker, varslinger til abonnenter, sonderesultater, arbeidsflyter, runbooks og varslene OneUptime sender hovedadministratorene sine om seg selv.

En server tar jobbene i køene med mindre den kjører med `DISABLE_QUEUE_WORKERS=true`:

- **Docker Compose:** `app`-containeren tar dem. Med `worker`-profilen i `docker-compose.scale.yml` setter du `DISABLE_QUEUE_WORKERS=true`, og da tar `worker`-containerne dem i stedet.
- **Kubernetes:** `app`-podene tar dem. Med `worker.enabled` setter chartet `DISABLE_QUEUE_WORKERS=true` på `app`-podene, og `<release>-worker`-podene tar dem i stedet.

`WORKER_QUEUES` angir køene en server tar jobber fra, slik at jobbene som tilkaller folk, kjører atskilt fra den store mengden telemetri. Fra skaleringsprofilen medium og oppover kjører chartet `<release>-critical-worker`-pods, som alene tar vakttilkallinger og eskaleringer, resultatene fra sondene, evalueringene til telemetrimonitorene og oppfølgingen av nye hendelser (`WORKER_QUEUES=critical`), og `app`- og `worker`-podene overlater de køene til dem (`WORKER_QUEUES=-critical`): Da kan ikke en flom av telemetri forsinke tilkallingene. På Docker Compose gjør `critical-worker`-profilen i `docker-compose.scale.yml` det samme.

På Enterprise Edition viser **Admin Dashboard > OneUptime-tilstand > Bakgrunnskøer** hvor mange workere som tar jobbene i hver kø, og hvilken utgivelse hver av dem kjører.

### Når ingen server tar køene

Når ingen server tar jobber fra en kø, venter jobbene i den, og ingen av dem kjører, men køen ser likevel rolig ut: Av hver planlagte jobb venter bare én kjøring der, den neste, så nesten ingenting telles som ventende. Toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nevner slike køer, som noe som må rettes når vakttilkallinger eller varslinger er blant dem. De sier også fra når de planlagte jobbene i en kø er mer enn fem minutter forsinket selv om en worker er tilkoblet, og når OneUptimes egne sjekker, som sender hovedadministratorene varslene deres og e-postene om kapasitet, ikke har kjørt på 15 minutter.

Slik får du en server til å ta køene igjen:

- **Docker Compose:** sett `DISABLE_QUEUE_WORKERS=false` i `config.env`, slik at `app`-containeren tar dem. Eller behold `worker`-containerne: Legg `COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml` og `COMPOSE_PROFILES=worker` i `config.env`, slik at `npm start` og `npm run update` beholder dem. Kjør deretter `npm start`. Hvis `worker`-containerne kjører, leser du loggen deres med `npm run logs -- worker`.
- **Kubernetes:** se hvorfor worker-podene ikke tar noen jobber:

  ```bash
  kubectl get pods -l app=<release>-worker
  kubectl logs deploy/<release>-worker
  ```

  Pods som stadig starter på nytt, mangler ofte minne: øk `worker.resources`, og kjør deretter `helm upgrade`.

Når køene er dem `WORKER_QUEUES=-critical` overlater til de kritiske workerne (`WorkerCritical`, `MonitorIngest`, `TelemetryMonitorEvaluation` og `RecordCreatedFollowUp`), nevner løsningen de kritiske workerne i stedet. På Docker Compose sjekker du at `COMPOSE_PROFILES` nevner `critical-worker`, kjører `npm start` og leser loggen deres med `npm run logs -- critical-worker`: Der sier jobbene i de køene hvorfor de feiler. På Kubernetes ser du på samme måte hvorfor `<release>-critical-worker`-podene ikke tar noen jobber, og i loggen deres hvorfor jobbene i de køene feiler; øk `criticalWorker.resources` for pods som stadig starter på nytt. Når de kritiske workerne henger etter, nevner OneUptime-tilstand `CRITICAL_WORKER_REPLICAS` på Docker Compose, og `criticalWorker.keda.maxReplicas` eller `criticalWorker.replicaCount` på Kubernetes.

OneUptime teller workerne i PostgreSQL, der hver av dem hvert 30. sekund melder at den tar jobber fra en kø. Når det ikke kan leses, sier OneUptime det i stedet for å si at køene er i orden: Toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nevner **Køworkere** som en sjekk som ikke kunne kjøre, og siden Bakgrunnskøer viser workerne deres som ukjente.

### Når en planlagt jobb stopper eller stadig feiler

OneUptime kjører rundt 240 planlagte jobber på disse køene: vakteskaleringer, heartbeat-sjekker, oppbevaring, fornyelse av sertifikater og, på Enterprise Edition, sikkerhetskopier. Hver kjøring registrerer i PostgreSQL når den startet, hvor lang tid den tok og hvordan den endte, enten du sender OneUptimes egen telemetri noe sted eller ikke. **Admin Dashboard > OneUptime-tilstand > Planlagte jobber** viser hver jobb, i alle utgaver, med tidsplanen, den siste kjøringen, hvordan den endte, og hvor mange kjøringer på rad som feilet.

Toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` nevner:

- en jobb som ikke har startet på tre av intervallene sine: den neste kjøringen er kanskje ikke lagt i kø. En jobb på en kø ingen server tar, overlates til funnet for den køen, ovenfor.
- en jobb der de tre siste kjøringene feilet eller gikk ut på tid, med den siste feilen. En kjøring som feiler, kjøres ikke på nytt: jobbens neste planlagte kjøring er det nye forsøket.
- en jobb der de tre siste kjøringene ble hoppet over fordi den forrige kjøringen fortsatt pågikk: en kjøring tar lengre tid enn jobbens tidsplan tillater, så jobben kjører sjeldnere enn tidsplanen sier.

En jobb som ikke har startet, eller som stadig feiler, er noe som må rettes når det er en vakt-, eskalerings- eller heartbeat-jobb, og ellers verdt en titt. En jobb som hoppes over, er verdt en titt. En jobb som dispatcheren dens bare kjører når det er arbeid å gjøre, for eksempel en jobb som varsler eiere, nevnes aldri som en jobb som ikke kjører: Det gjør dispatcheren. På en ny installasjon nevnes ikke en jobb uten registrert kjøring før tre av intervallene dens har gått.

En jobb som stoppet, kjører igjen når den neste kjøringen er lagt i kø: Hver server som tar køene, legger den neste kjøringen av hver jobb i kø når den starter, og legger en kjøring som er borte, i kø igjen innen få sekunder etter tidspunktet. Den logger hver kjøring den ikke kunne legge i kø som en feil, med `Could not queue the run of`. For å se hvorfor en jobb feiler, leser du loggen til disse serverne etter jobbens navn:

- **Docker Compose:** `npm run logs -- app`, eller `npm run logs -- worker` når `worker`-containerne tar køene.
- **Kubernetes:** `kubectl logs deploy/<release>-app`, eller `kubectl logs deploy/<release>-worker` når `worker.enabled` er satt.

### Når bakgrunnsjobber stadig feiler

Hver bakgrunnsjobb som feiler for godt, etter det siste forsøket, beholdes i PostgreSQL etter køen sin, med dataene sine, den siste feilen og de siste linjene den logget, begge deler med hemmeligheter fjernet. En kø beholder de siste 100 mislykkede jobbene sine, `MonitorIngest` og `TelemetryMonitorEvaluation` de siste 50, og revisjonsloggen flere, som beskrevet nedenfor. En kjøring som stopper ved tidsgrensen og returnerer innenfor respittiden sin, er ikke en feil.

**Admin Dashboard > OneUptime-tilstand > Bakgrunnskøer** viser, i alle utgaver, bakgrunnsjobbene som feilet den siste timen: hvor mange ganger hver feilet de siste 15 minuttene og i løpet av timen, når den feilet første og siste gang, og hvorfor den feilet sist. Bare de mislykkede jobbene køen beholder, telles. Når 10 eller flere jobber i én kø feilet de siste 15 minuttene, nevner toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` den køen, jobben som feilet sist og feilen dens, som verdt en titt. På Enterprise Edition viser **Admin Dashboard > OneUptime-tilstand > Bakgrunnskøer** den køen som feilende, og en kø med færre feil den siste timen med hvor mange. De mislykkede jobbene en kø beholder, uansett hvor gamle, gjør den ikke lenger rød.

For å se hvorfor jobbene feiler, leser du feilen listen viser, og deretter loggen til serverne som tar køene, med kommandoene ovenfor: Hver feil logges som `Queue job failed`, med jobbens navn. Rett det feilen nevner, ofte en e-postserver, en webhook eller en annen tjeneste som avviser OneUptime. Når jobbene slutter å feile, synker tallene etter hvert som timen går.

Når du har rettet det, kjører du de mislykkede jobbene på nytt. Hver jobb i listen har **Prøv på nytt**, som kjører hver mislykket jobb av den én gang til, og **Forkast**, som fjerner dem med dataene deres når du bekrefter. Begge virker på hver mislykket jobb av den som køen beholder, uansett hvor gammel. På Enterprise Edition viser **Vis feil** ved siden av en kø på **Bakgrunnskøer** de mislykkede jobbene dens, med **Prøv alle på nytt** og **Forkast alle**. Bare en hovedadministrator kan bruke dem, og **Admin Dashboard > OneUptime-tilstand > Tilstandslogg** registrerer hver bruk: hvem, hvilken kø og jobb, og hvor mange jobber. Du trenger ikke lenger kødashbordet (`ENABLE_QUEUE_DASHBOARD`) til dette.

### Når oppføringer i revisjonsloggen ikke kunne lagres

En worker lagrer hver oppføring i revisjonsloggen i ClickHouse. Når ClickHouse avviser innsettingen, prøves jobben som inneholder oppføringen, på nytt i omtrent ett døgn. En jobb som fortsatt feiler, beholdes blant revisjonsloggens mislykkede jobber, de 10 000 siste av dem, uansett hvor gamle: Omstarter, utrullinger og nye workere fjerner dem ikke lenger. Oppføringene dens er ikke lagret noe annet sted.

Så lenge revisjonsloggen beholder noen, sier toppen av **OneUptime-tilstand** og `npm run doctor` det, med minst hvor mange oppføringer: Hver jobb inneholder én oppføring eller flere. Når ClickHouse tar imot innsettinger igjen, for eksempel når disken har plass, velger du **Prøv på nytt** under det funnet på den første siden av **OneUptime-tilstand**. Hver jobb kjører én gang til, og oppføringene dens vises i revisjonsloggen når en worker lagrer dem, med tidspunktet de lagres. På Enterprise Edition gjør **Prøv alle på nytt** det samme i feilene til køen `AuditLogWrite` på **Bakgrunnskøer**. **Forkast** fjerner oppføringene for godt. Bare en hovedadministrator kan gjøre noen av delene, og **Admin Dashboard > OneUptime-tilstand > Tilstandslogg** registrerer hver bruk.

### Når en prosess stadig starter på nytt

Hver serverprosess i OneUptime (appen, og worker, ingest og telemetry writer der de kjører for seg) rapporterer til Valkey hvert 10. sekund: versjonen sin, minnet sitt og hvor lenge hendelsesløkken var blokkert. **Admin Dashboard > OneUptime-tilstand > Prosesser** viser dem, i alle utgaver, med hvordan hver kjøring de siste 24 timene endte: stoppet, endte uten en ren avslutning, krasjet eller klarte ikke å starte, med den første linjen av feilen. En mislykket start blir stående i listen i ett døgn, så du fortsatt kan lese hvorfor etter at du har rettet det.

Toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` sier fra når:

- en container eller pod har startet på nytt 3 ganger eller mer i løpet av en time etter kjøringer som endte uten en ren avslutning, krasjet eller ikke klarte å starte. Fra 10 ganger er det noe som må rettes. En rullerende oppgradering, en oppskalering og `docker compose restart` telles ikke: De stopper hver prosess rent, eller starter nye pods;
- en prosess brukte mer enn 90 % av containerens minnegrense i hver av de tre siste rapportene, eller, fra en eldre utgivelse, som kjører Node.js, mer enn 90 % av heapen sin;
- hendelsesløkken til en prosess var blokkert i ett sekund eller mer i hver av de tre siste rapportene;
- ingen prosess med en rolle har rapportert på en stund, og de siste stoppet ikke rent.

En kjøring som endte uten en ren avslutning, ble drept: oftest fordi den gikk tom for minne, noen ganger på grunn av en mislykket helsesjekk eller en tapt node. Når den sist brukte 90 % eller mer av minnet sitt, sier OneUptime at den trolig gikk tom. Slik gir du en prosess mer minne:

- **Docker Compose:** OneUptimes containere har ingen minnegrense, så gi serveren mer minne. På en liten server slår du heller på low-RAM-profilen: sett `ONEUPTIME_COMPOSE_OVERLAY=low-ram` og `SERVER_PRODUCTS=monitoring-and-status-pages` i `config.env`, og kjør deretter `npm start`. Med den profilen har hver container en minnegrense: øk appens ved å sette `mem_limit` under `app` i `docker-compose.override.yml`, og kjør deretter `npm start`. Les hva en container logget før den stoppet, med `docker compose logs app`.
- **Kubernetes:** øk `app.resources.limits.memory` i verdiene dine (det samme under `worker`, `telemetryWriter` eller `ingest` for de podene), og kjør deretter `helm upgrade`. Les hva en pod logget før den siste omstarten, med `kubectl logs --previous <pod>`.

Når Valkey er nede, kan ikke siden vise prosessene, og OneUptime-tilstand viser dem blant sjekkene den ikke kunne kjøre.

### Når deler av OneUptime kjører ulike utgivelser eller innstillinger

Etter en oppgradering fortsetter en del av OneUptime som ikke fulgte med, å kjøre den gamle utgivelsen: en ny pod som ikke kan hente imaget sitt, slik at den gamle fortsetter å svare, en worker som er låst til en eldre tag, en container som ikke ble opprettet på nytt, en global sonde eller Runner du startet selv. **Admin Dashboard > OneUptime-tilstand > Versjoner** viser, i alle utgaver, denne serverens utgivelse, bygg og utgave, hver serverprosess, hver global sonde og replikaene dens, hver global Runner, og versjonen PostgreSQL, ClickHouse og Valkey hver rapporterer. En del som kjører en annen utgivelse enn serveren, er merket, med hvordan du oppdaterer den.

**Admin Dashboard > OneUptime-tilstand > Globale sonder** viser de globale sondene og de globale Runnerne sammen, i alle utgaver: om hver er tilkoblet, utgivelsen dens sammenlignet med serverens, og når den sist ble sett. Raden til en global sonde sier også når den henger etter, hvor mange av replikaene som rapporterer, hvor mange av dem som har problemer, hvor travle de er, hvor mange resultater de har forkastet, og autoskalereren som kjører dem. Funnene i OneUptime-tilstand som nevner en sonde eller en Runner, står på raden dens, og hvert av dem åpner oversikten, der løsningen står. Så lenge både Runbooks og Code er slått av, kjører ikke noe arbeid på en Runner, så ingen vises.

**Admin Dashboard > OneUptime-tilstand > Globale sonder** viser, i alle utgaver, under **Sondereplikaer**, hver replika av hver tilkoblet sonde som har rapportert de siste 5 minuttene, med det den rapporterte: utgivelsen, når den sist rapporterte, hva som er galt med den og siden når den har kjørt, hvor mange sjekker, syntetiske nettlesersjekker og pollinger av nettverksenheter den kjører samtidig av hvor mange den kan, resultatene som venter på å bli sendt og dem den har forkastet siden den startet, den lengste stoppen, minnet sitt, og om den kan pinge og kjøre en nettleser. Tallet et funn i OneUptime-tilstand gjelder, er merket: i rødt der resultater eller sjekker gikk tapt, ellers i gult. OneUptime-tilstand leser først replikaene til hver tilkoblet global sonde, deretter replikaene til de egendefinerte sondene som rapporterte sist, opptil 200 sonder til sammen, så funnene til en global sonde aldri utelates der mange egendefinerte sonder er tilkoblet.

Hver serverprosess rapporterer også hva den leser av sine egne innstillinger. Toppen av **OneUptime-tilstand**, `npm run doctor` og `HelmChart/Public/diagnose.sh` sier fra når:

- serverprosesser har kjørt ulike versjoner side om side i mer enn 10 minutter, med rollene og vertene på hver versjon. En rullerende oppgradering erstatter podene sine i løpet av minutter og rapporteres ikke;
- en innstilling som alle prosesser må dele, er ulik mellom dem i mer enn 10 minutter: `ENCRYPTION_SECRET`, `ONEUPTIME_SECRET`, `DATABASE_NAME`, `CLICKHOUSE_DATABASE`, `HOST` og `HTTP_PROTOCOL`, og `SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY` mellom app-, ingest- og worker-prosessene. Funnet nevner innstillingen og prosessene på hver side, aldri en verdi. Hver prosess sammenligner et nøklet fingeravtrykk, aldri verdien eller en vanlig hash av den, og fingeravtrykkene forlater aldri serveren;
- `NODE_TLS_REJECT_UNAUTHORIZED=0`, eller en `ENCRYPTION_SECRET` som fulgte med, er satt i noen prosesser og ikke i andre, med navnene på dem, uansett hvilken prosess som svarer;
- en innstilling har en ugyldig verdi i en prosess, med rollene som bruker standardverdien i stedet, for eksempel `DATABASE_MAX_OPEN_CONNECTIONS (worker)`;
- en tilkoblet global sonde kjører en utgivelse som ligger én minor-versjon eller mer fra serverens, etter at serverens utgivelse har kjørt i 10 minutter, eller replikaene dens har kjørt ulike utgivelser side om side i 10 minutter. Forhåndsutgivelser og testbygg av serveren sammenlignes ikke.

Slik får du alle deler over på én utgivelse og de samme innstillingene:

- **Docker Compose:** sett hver innstilling én gang i `config.env`, fjern den fra enhver `docker-compose.override.yml` som setter den for én tjeneste, og kjør `npm start`. Den oppretter hver container på nytt med utgivelsen `config.env` angir (`APP_TAG`). `npm run update` oppdaterer også sondene og Runneren som Docker Compose kjører.
- **Kubernetes:** sett hver innstilling én gang for alle komponenter i verdiene dine, ikke i én komponents `extraEnv`, og kjør `helm upgrade`. Når nye pods ikke erstatter de gamle, viser `kubectl rollout status deployment/<name>` og `kubectl describe pod <pod>` hvorfor. Pods som beholdt en gammel verdi av en Secret du endret, tar den nye når de starter på nytt: `kubectl rollout restart deployment/<name>`.
- **En sonde eller Runner du startet selv:** hent `oneuptime/probe:<release>` eller `oneuptime/runner:<release>` for serverens utgivelse, og start den på nytt.

## Tilkoblinger ut av nettverket ditt

Fem tilkoblinger opprettes med mindre du endrer en innstilling:

- Én gang om dagen spør appen GitHubs API (`api.github.com`) om det har kommet en nyere utgivelse. Den leser også sikkerhetsmeldingene som OneUptime har publisert, slik at hovedadministratorene dine får beskjed når en av dem påvirker versjonen du kjører ([Oppdaterings- og sikkerhetskontroller](/docs/self-hosted/update-checks)). Du slår det av med `updateCheck.disabled: true` i Helm-chartet, eller med `DISABLE_UPDATE_CHECK=true` i `config.env` på Docker Compose.
- Én gang om dagen forteller appen `oneuptime.com` installasjonens adresse og hvilken versjon den kjører, slik at OneUptime vet hvilke installasjoner som fortsatt kjører en utgivelse med et sikkerhetsproblem. Det sendes ingenting om brukerne, prosjektene eller overvåkingsdataene dine. Du slår det av med `instanceCheckIn.disabled: true` i Helm-chartet, eller med `DISABLE_INSTANCE_CHECK_IN=true` i `config.env` på Docker Compose.
- Registrerer noen seg med «Varsle meg om sikkerhetsoppdateringer og nye utgivelser» avkrysset, slik den er fra starten, sendes personens navn og e-post, et eventuelt firma og telefonnummer, og installasjonens adresse og versjon til `oneuptime.com`. Fjern avkryssingen på et nettverk uten internettilgang. Når det daglige kallet ovenfor er slått av, viser skjemaet den ikke lenger, og ingenting sendes.
- På Kubernetes faller sonder tilbake på de offentlige resolverne `8.8.8.8` og `1.1.1.1` etter klyngens egen DNS. Sett `dnsConfig.nameservers` til `[]` for å holde alle oppslag på din egen DNS.
- Hver sonde spør google.com, facebook.com, microsoft.com, youtube.com og apple.com om den fortsatt når internett: når den starter, hvert tiende minutt og etter en mislykket sjekk av en offentlig adresse ([Når en sonde mister internettilgangen](/docs/probe/custom-probe#når-en-sonde-mister-internettilgangen)). Du slår det av med `probes.<name>.internetAccessCheckEnabled: false` i Helm-chartet, eller med `GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false` i `config.env` på Docker Compose.

Alt annet kobler seg bare utover når du slår det på, og hver har en side som oppgir de nøyaktige adressene som må tillates:

| Utgående tilkobling | Brukes til | Les mer |
| --- | --- | --- |
| E-post (SMTP, eller API-et til SendGrid) | Varslinger og invitasjoner | [SMTP](/docs/emails/smtp) |
| Twilio | SMS og telefonsamtaler | [Twilio-integrasjon](/docs/self-hosted/twilio-integration) |
| Push-reléet til OneUptime, Expo eller push-serveren til en telefon uten Google | Mobile push-varslinger | [Push-varslinger](/docs/self-hosted/push-notifications) |
| Slack og Microsoft Teams | Varslinger og handlinger i arbeidsområdet | [Slack-integrasjon](/docs/self-hosted/slack-integration) |
| En LLM-leverandør, som OpenAI, Anthropic, Microsoft Foundry eller en modell du kjører selv | OneUptime AI | [LLM-leverandører](/docs/ai/llm-provider) |
| `oneuptime.com` | Aktivere en Enterprise-lisens på nett | [Enterprise Edition](/docs/self-hosted/enterprise) |
| Let's Encrypt | Sertifikater OneUptime bestiller selv: for installasjonens adresse med `PROVISION_SSL=true` (`ssl.provision` i Helm-chartet), og for statussiders egne domener | [Statussidesertifikater](/docs/status-pages/branding-and-domains#ssl-sertifikater) |
| Utstederen av et sertifikat, på adressen sertifikatet oppgir | Å spørre om den har tilbakekalt sertifikatet til en `https`-adresse som en av monitorene dine sjekker | [SSL-sertifikat-monitor](/docs/monitor/ssl-certificate-monitor) |
| ClamAVs signaturoppdateringer, fra `database.clamav.net` | Skanning etter skadevare i filene folk sender, når du slår på ClamAV-en som følger med OneUptime | [Skanning etter skadevare](/docs/forms/sharing-and-security#skanning-etter-skadevare) |
| Heartbeat-URL-en du angir, for eksempel den til en monitor for innkommende forespørsler på OneUptime Cloud | Å si fra til noen utenfor OneUptime når den, databasene dens eller workerne dens stopper | [Overvåk OneUptime utenfra](/docs/installation/docker-compose#overvåk-oneuptime-utenfra) |

Tilkoblinger den andre veien – SendGrid som leverer innkommende e-post, og Slack og Microsoft Teams som ringer tilbake – krever at ingress kan nås fra internett. Hvilke private adresser appen og sondene kan nå, bestemmer du: se [Tilgang til privat nettverk](/docs/self-hosted/private-network-access).

OneUptimes logo ligger inne i hver e-post som OneUptime sender, så den vises selv på et nettverk uten internettilgang, og når en e-post åpnes, blir ingen annen vert spurt om noe. En logo du laster opp selv, ligger også inne i e-posten: din egen logo når den er en PNG, JPEG eller GIF, og logoen til en statusside når den er en PNG, JPEG, GIF, WebP eller SVG, som OneUptime gjør om til et bilde i størrelse med e-postens topptekst. Alle andre bilder du laster opp, vises fra OneUptime-URL-en din, som de som leser disse e-postene, må kunne nå, og det samme gjelder SVG-logoen til en statusside der ordene er tekst og ikke former.

## Neste steg

:::cards
- [Docker Compose](/docs/installation/docker-compose): Installer alle komponentene på én maskin.
- [Dimensjonering og kapasitetsplanlegging](/docs/installation/sizing): Hvor mye CPU, minne og disk hvert lag trenger.
- [Egne sonder](/docs/probe/custom-probe): Kjør en sonde inne i et annet nettverk.
- [Enterprise Edition](/docs/self-hosted/enterprise): Hva Enterprise-imagene legger til, og hvordan lisensiering fungerer.
:::
