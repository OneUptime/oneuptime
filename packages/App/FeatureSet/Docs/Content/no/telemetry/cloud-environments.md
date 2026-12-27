# Skymiljøer

Et **Skymiljø** er stedet der containerne dine kjører på en administrert skyplattform: kontoen og regionen til et ECS-cluster, prosjektet og regionen til Cloud Run, abonnementet og regionen til Container Apps. OneUptime oppretter et første gang telemetrien din kommer frem med de riktige ressursattributtene, og samler hver arbeidsbelastning som kjører der. Det er ingenting å registrere for hånd.

Miljøer vises i App-plattformer, et eget produkt: **App-plattformer → Oversikt** grupperer dem etter plattform og viser de som har blitt stille først, **App-plattformer → Alle apper** viser hver app som kjører i dem, og **App-plattformer → Alle miljøer** viser alle. Ressursene i skykontoene dine, som virtuelle maskiner, bøtter og administrerte databaser, finnes i Sky: se [Skyressurser](/docs/telemetry/cloud-resources).

For å se miljøene eller appene til én skykonto, filtrer **Alle miljøer** eller **Alle apper** med filterbrikken **Skykonto**: Den viser hver konto miljøene ligger i, under sin sky, og beholder kontoene du velger, eller alle de andre. På **Sky → Oversikt** teller kortet **App-plattformer** miljøene og appene i de tilkoblede skykontoene dine, og hvert tall åpner listen sin med brikken allerede satt til de kontoene. Fjern brikken for å se hele listen.

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): Oppgaver på Fargate eller EC2, med CPU og minne per oppgave.
- [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run): Tjenester og jobber, også oppført som serverløse funksjoner.
- [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps): Replikaer, med region og abonnement satt for hånd.
- [Andre skyplattformer](/docs/telemetry/cloud-other-platforms): Elastic Beanstalk, App Runner, App Engine, App Service og Container Instances.
:::

## Slik fungerer det

```mermaid title="Slik blir telemetri til et skymiljø"
flowchart TB
    subgraph workload["Arbeidsbelastningen din"]
        direction LR
        app["App med en<br/>OpenTelemetry-SDK"]
        sidecar["Sidecar-collector<br/>(valgfri)"]
    end
    app -->|"OTLP"| sidecar
    app -->|"OTLP + token"| ingest["OneUptime"]
    sidecar -->|"OTLP + token"| ingest
    ingest -->|"administrert<br/>cloud.platform"| env["Skymiljø<br/>plattform · region · konto"]
    ingest -->|"service.name"| svc["Tjenester"]
    env --> inst["Instanser<br/>én rad per oppgave"]
```

- **En ressursdetektor forteller hvor arbeidsbelastningen kjører.** En OpenTelemetry-ressursdetektor, i SDK-en eller i en collector, leser plattformens metadata og setter `cloud.platform`, `cloud.account.id` og `cloud.region` på alt arbeidsbelastningen sender. Der det ikke finnes noen detektor, setter du dem selv.
- **Miljøet samler alt.** Hver arbeidsbelastning med samme plattform, konto og region havner i ett miljø. Tjenestene beholder sine egne rader under **Tjenester**.
- **Hver kjørende oppgave er en instans.** Fanen **Instanser** i miljøet viser de kjørende oppgavene, instansene eller replikaene, med CPU og minne i sanntid der plattformen kan levere dem.
- **Hver tjeneste er en app.** En ECS-tjeneste, en Cloud Run-tjeneste eller en Container App er en app i miljøet sitt, og OneUptime tar vare på revisjonene den kjører: se [Apper og utrullinger](#apper-og-utrullinger).
- **Strømmede CloudWatch-logger teller også.** En AWS-konto som [strømmer CloudWatch-loggene sine](/docs/telemetry/cloud-streaming), legger loggene fra App Runner-tjenestene, Elastic Beanstalk-miljøene og ECS-oppgavene og -klyngene sine på fanen **Logger** i miljøet deres, og miljøet dukker opp med dem hvis ingen app har rapportert til det ennå. De lager ingen app: en app får navn etter sin egen telemetri.

## Før du begynner

- **En inntaksnøkkel.** Opprett en nøkkel av typen **Server** under **Prosjektinnstillinger → Telemetri og APM → Inntaksnøkler**, og kopier tokenet: se [Opprett en inntaksnøkkel](/docs/telemetry/open-telemetry#opprett-en-inntaksnøkkel). Det er en hemmelighet: hver plattformside viser hvor du oppbevarer det i hemmelighetslageret til den skyen.
- **OpenTelemetry i applikasjonen din.** En OpenTelemetry-SDK som eksporterer OTLP, eller en OpenTelemetry Collector som kjører ved siden av applikasjonen.

## Støttede plattformer

| Plattform | `cloud.platform` | `cloud.*` fylles ut av | Instansidentitet | Veiledning |
| ------------------------- | --------------------------- | ---------------------- | --------------------------------- | ------------------------------------------------------------------ |
| AWS ECS / Fargate | `aws_ecs` | ressursdetektor | `aws.ecs.task.arn` | [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs) |
| AWS Elastic Beanstalk | `aws_elastic_beanstalk` | ressursdetektor | `host.id` | [Andre skyplattformer](/docs/telemetry/cloud-other-platforms) |
| AWS App Runner | `aws_app_runner` | satt for hånd | `host.name` | [Andre skyplattformer](/docs/telemetry/cloud-other-platforms) |
| Google Cloud Run | `gcp_cloud_run` | ressursdetektor | `faas.instance` | [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run) |
| Google App Engine | `gcp_app_engine` | ressursdetektor | `faas.instance` | [Andre skyplattformer](/docs/telemetry/cloud-other-platforms) |
| Azure Container Apps | `azure_container_apps` | ressursdetektor | `azure.container_app.instance.id` | [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps) |
| Azure Container Instances | `azure_container_instances` | satt for hånd | `host.name` | [Andre skyplattformer](/docs/telemetry/cloud-other-platforms) |
| Azure App Service | `azure_app_service` | ressursdetektor | `azure.app_service.instance.id` | [Andre skyplattformer](/docs/telemetry/cloud-other-platforms) |

- **Ressursdetektor:** en OpenTelemetry-ressursdetektor, i SDK-en eller i Collectorens prosessor `resourcedetection`, setter attributtene `cloud.*` for deg.
- **Satt for hånd:** det finnes ingen detektor, så du setter attributtene i `OTEL_RESOURCE_ATTRIBUTES`. Plattformens side viser den nøyaktige linjen.
- **Azure-detektorene vet mindre.** Detektorene for Container Apps kjenner verken regionen eller abonnementet, og App Service-detektorene for Node.js og .NET kjenner ikke abonnementet (Collectorens gjør det): sett selv det som mangler.
- **Azure-stavemåter med punktum fungerer.** Azure-detektorene for Node.js og .NET skriver `azure.container_apps` og `azure.app_service`. OneUptime skriver dem om til verdiene med understrek ovenfor når de mottas.

## Slik identifiserer OneUptime et miljø

Det finnes ett miljø for hver kombinasjon av tre ressursattributter:

| Attributt | Påkrevd | Hva det er |
| ------------------ | -------- | ------------------------------------------------------------------------------------------- |
| `cloud.platform` | Ja | En av verdiene i [Støttede plattformer](#støttede-plattformer) |
| `cloud.account.id` | Nei | AWS-konto-ID-en, Google Cloud-prosjekt-ID-en eller Azure-abonnements-ID-en |
| `cloud.region` | Nei | Regionen, for eksempel `us-east-1`, `us-central1` eller `eastus` |

OneUptime setter sammen de tre med `|` til **miljønøkkelen**, og gir miljøet navn etter de samme verdiene, for eksempel _AWS ECS · us-east-1 · 123456789012_:

```text title="Environment keys"
aws_ecs|123456789012|us-east-1
gcp_cloud_run|my-project|us-central1
azure_container_apps|00000000-0000-0000-0000-000000000000|eastus
```

> [!IMPORTANT]
> En del som mangler, blir stående i nøkkelen som et tomt segment: `aws_ecs||us-east-1`. En arbeidsbelastning som utelater `cloud.account.id`, havner derfor i et annet miljø enn en som setter den. Det er den vanlige grunnen til at du ser to miljøer der du ventet ett.

### Instansidentitet

Innenfor et miljø får hver kjørende oppgave, instans eller replika én rad under **Instanser**. Navnet kommer fra det første av disse ressursattributtene som telemetrien har med seg:

1. `aws.ecs.task.id`
2. `aws.ecs.task.arn` (forkortet til oppgave-ID-en)
3. `faas.instance`
4. `azure.container_app.instance.id`
5. `azure.app_service.instance.id`
6. `service.instance.id`
7. `container.id`
8. `host.id`
9. `host.name`

Plattformens egen identitet kommer først med vilje. En sidecar-collector og applikasjonens SDK ser den begge to, og den overlever omstarter. En SDK finner som regel på en ny `service.instance.id` for hver prosess (Node.js-SDK-en gjør det som standard), så hvis den var nøkkelen først, ville én ECS-oppgave bli delt i to rader. `service.instance.id` brukes når plattformen ikke setter noen egen identitet. Kolonnen **Instansidentitet** i [Støttede plattformer](#støttede-plattformer) nevner attributtet et typisk oppsett bruker på hver plattform.

### Legg til et miljø

Inntaket oppretter miljøer for deg, så det er ingenting å skrive inn. Åpne **App-plattformer → Alle miljøer** og klikk **Legg til skymiljø**: velg hvor applikasjonen din kjører, så viser veiledningen OpenTelemetry-innstillingene for den plattformen, med OneUptime-URL-en og inntaksnøkkelen din allerede fylt ut. Det siste trinnet, **Vent på tilkobling**, sier fra når de første dataene for miljøet har kommet inn, og lenker til det. For å vise et annet navn velger du **Rediger detaljer** på kortet **Miljødetaljer** på miljøets side **Innstillinger** og skriver et **Visningsnavn**.

## Apper og utrullinger

Hver tjeneste et miljø kjører, er en app i det, navngitt slik plattformens konsoll navngir den. **App-plattformer → Alle apper** viser hver app med revisjonen den kjører og forespørslene, feilraten og p95-latensen dens den siste timen, og fanen **Apper** i et miljø viser miljøets egne. En App Service-app som ikke sender spor, viser der i stedet nettstedets tall fra Azure Monitor: forespørslene Azure telte, andelen besvart med en 5xx-status og gjennomsnittlig svartid. Det samme gjør en app på Container Apps, Cloud Run, App Engine eller App Runner, med tallene skyen måler; forespørslene til en ECS-app kommer bare fra sporene.

| Plattform | App | Holdt adskilt av | Revisjon |
| --- | --- | --- | --- |
| AWS ECS / Fargate | `aws.ecs.task.family`, ellers `service.name` | `aws.ecs.cluster.arn` | `aws.ecs.task.revision`, ellers `service.version` eller `container.image.tag` |
| AWS Elastic Beanstalk | `service.name` | `deployment.environment.name` | `service.version` |
| AWS App Runner | `service.name` | — | `service.version`, ellers `container.image.tag` |
| Google Cloud Run | `faas.name`, ellers `service.name` | — | `faas.version`, ellers `service.version` |
| Google App Engine | `faas.name`, ellers `service.name` | — | `faas.version`, ellers `service.version` |
| Azure Container Apps | `service.name` | — | `service.version`, ellers `container.image.tag` |
| Azure Container Instances | `service.name` | — | `service.version`, ellers `container.image.tag` |
| Azure App Service | `service.name` | `deployment.environment.name` | `service.version` |

Det første attributtet telemetrien bærer, navngir appen, så en app på en plattform uten ressursdetektor er fortsatt en app, ved sitt `service.name`. Den `unknown_service` som et SDK rapporterer når ingen `service.name` er satt, navngir ingen app.

- **En revisjon appen aldri har kjørt, er en utrulling.** OneUptime registrerer hvilken revisjon den erstattet, og når. Den første revisjonen OneUptime ser, er der appens historikk begynner, ikke en utrulling.
- **Å gå tilbake er en rollback.** Når revisjonen en app kjører, ikke rapporterer noe på 15 minutter mens en den kjørte før, fortsetter å kjøre, registrerer OneUptime en rollback til den.
- **Begge er endringer.** Hver er en stiplet linje i diagrammene til appen og miljøet, en linje i miljøets **Feed** og en [endringshendelse](/docs/telemetry/change-events) som OneUptime AI leser når den undersøker en hendelse i miljøet. **Nylige utrullinger** under **App-plattformer → Oversikt** viser de nyeste.
- **Det registreres høyst 12 nye revisjoner av en app i timen.** En `service.version` som endres med hvert bygg, ville ellers vært en utrulling i minuttet.

Siden til en app har en **Oversikt** med forespørslene, feilene, latensen, instansene og revisjonene som kjører nå, en fane **Revisjoner** med tallene for hver revisjon, fanene **Instanser**, **Logger** og **Spor**, filtrert til appen, og en fane **Anbefalinger** med monitorene OneUptime anbefaler for den: mislykkede operasjoner, feilutbrudd, trafikk som stopper og trege forespørsler, lest fra appens egne spans og dens `http.server.request.duration`, hver knyttet til appens miljø. **Sett opp varsler** åpner den; for en app med et navn som er for langt til å filtrere telemetrien etter, åpner den i stedet de anbefalte monitorene for appens tjeneste under **Tjenester**.

Et tall appen aldri har sendt, vises ikke som 0. Flisene for forespørsler, feilrate og latens for en app som ikke har sendt spor, viser **Ingen spor mottatt**, og flisen **Instanser** for en app som kjører og der telemetrien ikke nevner noen instans, viser **Ikke rapportert**. Til appen sender spor, logger, en instans og en versjon, åpner dens **Oversikt** med en **Oppsettsjekk**: en rad for hver type telemetri, **Mottatt**, **Ikke mottatt** eller **Må settes opp**, og hva som må legges til.

En app som ikke sender noe på 30 dager, fjernes sammen med revisjonene sine, og det samme gjør en revisjon som ingen instans rapporterer på 30 dager, med mindre appen fortsatt kjører den. Dagene telles tilbake fra miljøets siste telemetri, så et miljø som er blitt stille, beholder appene sine. På en selvdriftet OneUptime setter `CLOUD_APP_RETENTION_DAYS` de 30.

## Det som ikke er et skymiljø

| Du kjører på | Hvor det vises | Hvorfor |
| ------------------------------------------------------------------------------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------- |
| EC2, Compute Engine, Azure VM (`aws_ec2`, `gcp_compute_engine`, `azure_vm`) | **Verter** | En virtuell maskin er en vert. Se [OpenTelemetry-collector på verten](/docs/telemetry/host-otel-collector) |
| EKS, GKE, AKS, selvadministrert Kubernetes | **Kubernetes** | Rutes etter attributtene `k8s.*`. Se [Kubernetes-agent](/docs/telemetry/kubernetes-agent) |
| Lambda, Cloud Functions, Azure Functions (`aws_lambda`, `gcp_cloud_functions`, `azure_functions`) | **Serverløse funksjoner** | Rutes etter `faas.name`, eller etter `service.name` på en `cloud.platform` for FaaS. Se [Serverløse funksjoner](/docs/telemetry/serverless-functions) |
| Lastbalanserere, bøtter, administrerte databaser og andre IaaS- eller PaaS-ressurser | **Skyressurser** | Oppdaget fra målingene som Azure Monitor, CloudWatch og Cloud Monitoring publiserer. Se [Skyressurser](/docs/telemetry/cloud-resources) |

> [!NOTE]
> Cloud Run og App Engine vises med vilje på to steder. Detektoren deres setter både en administrert `cloud.platform` og `faas.name`, så hver tjeneste er også sin egen **Serverløs funksjon**, mens **Skymiljø** samler alle tjenestene i det prosjektet og den regionen. Den samme telemetrien arkiveres under begge.

## Koble til en arbeidsbelastning

Hver plattformside har disse stegene med den skyens egne kommandoer og konsollskjermer. I grove trekk:

:::steps
### Sett skyattributtene på telemetrien din

:::tabs
@tab Sidecar-collector
En ekstra container i oppgaven, instansen eller replikaen. Applikasjonen eksporterer til `localhost:4318`, og collectorens prosessor `resourcedetection` stempler `cloud.*` på alt som går gjennom den. Collectoren har tokenet, og på ECS sender den også CPU og minne per oppgave:

```yaml title="collector.yaml"
processors:
  resourcedetection:
    detectors: [env, ecs] # [env, gcp] on Cloud Run and App Engine; [env, azurecontainerapps] on Container Apps
    timeout: 5s
```
@tab SDK direct
Applikasjonens SDK eksporterer rett til OneUptime. Slå på plattformens ressursdetektor i SDK-en, for eksempel `OTEL_NODE_RESOURCE_DETECTORS=env,host,os,aws` i Node.js: hver plattformside viser bryteren for hvert språk. Det er ingen ekstra container, og ingen CPU eller minne for containeren.
:::

### Eksporter OTLP til OneUptime

:::tabs
@tab Sidecar-collector
```yaml title="collector.yaml"
exporters:
  otlphttp/oneuptime:
    endpoint: https://oneuptime.com/otlp
    headers:
      x-oneuptime-token: ${env:ONEUPTIME_TOKEN}
    sending_queue:
      sizer: items
      queue_size: 100000
      batch: {}

service:
  pipelines:
    traces:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
    metrics:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
    logs:
      receivers: [otlp]
      processors: [resourcedetection]
      exporters: [otlphttp/oneuptime]
```

Collectoren fyller ut `${env:ONEUPTIME_TOKEN}` fra en miljøvariabel som plattformen fyller fra hemmelighetslageret sitt: Secrets Manager, Secret Manager eller hemmeligheter i Container Apps.
@tab SDK direct
```bash
OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_TELEMETRY_INGESTION_TOKEN"
```
:::

Hvis du hoster OneUptime selv, bruker du `https://YOUR-ONEUPTIME-HOST/otlp`.

### Sjekk tilkoblingen

```bash
curl -i https://oneuptime.com/otlp/v1/validate \
  -H "x-oneuptime-token: YOUR_TELEMETRY_INGESTION_TOKEN"
```

`200` med `"valid": true` betyr at tokenet er godtatt. `401` betyr at det er ukjent, tilbakekalt, deaktivert eller utløpt, og svarets `message` sier hvilket. Innen ett minutt etter det første spennet, den første loggen eller målingen vises miljøet under **App-plattformer → Alle miljøer**.
:::

> [!TIP]
> De samme stegene finnes i dashbordet, med tokenet ditt fylt ut: under **App-plattformer → Alle miljøer**, klikk **Legg til skymiljø**. Fanen **Dokumentasjon** i hvert miljø har dem også.

## Hva du får

**Oversikt** for et miljø viser:

- **Forespørsler**, **Feilrate** og **p95-latens** fra spennene der forespørsler går inn i tjenestene dine, med diagrammer over forespørsler, feil og minne i tidsrommet du velger og en stiplet linje ved hver utrulling.
- **CPU** og **Minne** på tvers av de levende instansene, og en liste **Toppinstanser etter CPU**. De kommer fra målingene `container.cpu.utilization` og `container.memory.usage` som bærer instansidentiteten; på ECS fra `ecs.task.cpu.utilized` og `ecs.task.memory.utilized` fra receiveren `awsecscontainermetrics`.
- **Instanser**: hvor mange som har rapportert de siste 15 minuttene. Fanen **Instanser** har én rad for hver.
- **Apper**: appene miljøet kjører, de som trenger et blikk først, med forespørslene og feilene deres den siste timen.
- Fanene **Logger**, **Spor** og **Målinger**, filtrert til miljøet.

Et miljø som ennå ikke har sendt noe, viser **Venter**. Et der telemetrien stopper i 15 minutter, viser **Frakoblet**, og det neste spennet, den neste loggen eller målingen bringer det tilbake til **Tilkoblet**. Tid da OneUptime selv var nede eller holdt på å ta igjen etterslep, teller ikke med i de 15 minuttene.

### Etiketter og eiere

- **Fra telemetrien din:** et ressursattributt som `oneuptime.label.team=payments` legger til etiketten `team:payments` på miljøet.
- **Fra regler:** **App-plattformer → Innstillinger → Etikettregler** og **Eierregler** legger til etiketter og eiere på miljøer som samsvarer. Reglene i Sky gjelder for ressursene i skykontoene dine, og en regel som ble laget før de to ble delt, gjelder for begge. Se [Etikett- og eierregler](/docs/configuration/label-and-owner-rules).

## Feilsøking

[Feilsøking i skyen](/docs/telemetry/cloud-troubleshooting) går gjennom hver feil i den rekkefølgen de oppstår: et miljø som aldri vises, havner under **Verter** eller bare under **Serverløse funksjoner**, ikke har noen instanser eller ingen CPU og minne, viser **Frakoblet**, deler seg i to, eller ble laget for hånd og aldri matcher.

## Neste steg

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): Det vanligste oppsettet, med en komplett oppgavedefinisjon.
- [Feilsøking i skyen](/docs/telemetry/cloud-troubleshooting): Hva du skal sjekke når et miljø mangler eller er feil.
- [Skyressurser (IaaS og PaaS)](/docs/telemetry/cloud-resources): Lastbalanserere, bøtter og administrerte databaser fra skyens egen overvåking.
- [Serverløse funksjoner](/docs/telemetry/serverless-functions): Lambda, Cloud Functions og Azure Functions.
:::
