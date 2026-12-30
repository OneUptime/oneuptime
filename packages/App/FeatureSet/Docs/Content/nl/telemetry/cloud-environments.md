# Cloud-omgevingen

Een **Cloud-omgeving** is de plek waar je containers draaien op een beheerd cloudplatform: het account en de regio van een ECS-cluster, het project en de regio van Cloud Run, het abonnement en de regio van Container Apps. OneUptime maakt er een aan de eerste keer dat je telemetrie binnenkomt met de juiste resource-attributen, en bundelt elke workload die daar draait. Je hoeft niets met de hand te registreren.

Omgevingen staan in App-platforms, een eigen product: **App-platforms → Overzicht** groepeert ze per platform en toont eerst de omgevingen die stil zijn gevallen, **App-platforms → Alle apps** toont elke app die erin draait, en **App-platforms → Alle omgevingen** toont ze allemaal. De resources in je cloudaccounts, zoals virtuele machines, buckets en beheerde databases, staan in Cloud: zie [Cloud-resources](/docs/telemetry/cloud-resources).

Om de omgevingen of apps van één cloudaccount te zien, filter je **Alle omgevingen** of **Alle apps** met de filterchip **Cloud-account**: die toont elk account waarin de omgevingen staan, onder de cloud ervan, en houdt de accounts die je kiest, of alle andere. Op **Cloud → Overzicht** telt de kaart **App-platforms** de omgevingen en apps in je verbonden cloudaccounts, en elk getal opent zijn lijst met de chip al ingesteld op die accounts. Verwijder de chip om de hele lijst te zien.

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): Taken op Fargate of EC2, met CPU en geheugen per taak.
- [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run): Services en jobs, ook vermeld als serverless functies.
- [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps): Replica's, met de regio en het abonnement met de hand ingesteld.
- [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms): Elastic Beanstalk, App Runner, App Engine, App Service en Container Instances.
:::

## Hoe het werkt

```mermaid title="Hoe telemetrie een cloud-omgeving wordt"
flowchart TB
    subgraph workload["Je workload"]
        direction LR
        app["App met een<br/>OpenTelemetry-SDK"]
        sidecar["Sidecar-collector<br/>(optioneel)"]
    end
    app -->|"OTLP"| sidecar
    app -->|"OTLP + token"| ingest["OneUptime"]
    sidecar -->|"OTLP + token"| ingest
    ingest -->|"beheerde<br/>cloud.platform"| env["Cloud-omgeving<br/>platform · regio · account"]
    ingest -->|"service.name"| svc["Services"]
    env --> inst["Instanties<br/>één rij per taak"]
```

- **Een resource-detector vertelt waar de workload draait.** Een OpenTelemetry-resource-detector, in de SDK of in een collector, leest de metadata van het platform en zet `cloud.platform`, `cloud.account.id` en `cloud.region` op alles wat de workload verstuurt. Waar geen detector bestaat, stel je ze zelf in.
- **De omgeving bundelt alles.** Elke workload met hetzelfde platform, hetzelfde account en dezelfde regio komt in één omgeving terecht. De services houden hun eigen rijen onder **Services**.
- **Elke draaiende taak is een instantie.** Het tabblad **Instanties** van de omgeving toont de draaiende taken, instanties of replica's, met live CPU en geheugen waar het platform die kan leveren.
- **Elke service is een app.** Een ECS-service, een Cloud Run-service of een Container App is een app van zijn omgeving, en OneUptime bewaart de revisies die hij draait: zie [Apps en implementaties](#apps-en-implementaties).
- **Gestreamde CloudWatch-logboeken tellen ook mee.** Een AWS-account dat [zijn CloudWatch-logboeken streamt](/docs/telemetry/cloud-streaming), zet de logboeken van zijn App Runner-services, Elastic Beanstalk-omgevingen, en ECS-taken en -clusters op het tabblad **Logboeken** van hun omgeving, en de omgeving verschijnt met ze als nog geen app ernaar heeft gerapporteerd. Ze maken geen app: een app wordt genoemd naar zijn eigen telemetrie.

## Voordat je begint

- **Een ingestiesleutel.** Maak een sleutel van het type **Server** aan onder **Projectinstellingen → Telemetrie & APM → Ingestiesleutels** en kopieer het token: zie [Een ingestiesleutel maken](/docs/telemetry/open-telemetry#een-ingestiesleutel-maken). Het is een geheim: elke platformpagina laat zien waar je het bewaart in de geheimenopslag van die cloud.
- **OpenTelemetry in je applicatie.** Een OpenTelemetry-SDK die OTLP exporteert, of een OpenTelemetry Collector die naast de applicatie draait.

## Ondersteunde platforms

| Platform | `cloud.platform` | `cloud.*` ingevuld door | Instantie-identiteit | Handleiding |
| ------------------------- | --------------------------- | ---------------------- | --------------------------------- | ------------------------------------------------------------------ |
| AWS ECS / Fargate | `aws_ecs` | resource-detector | `aws.ecs.task.arn` | [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs) |
| AWS Elastic Beanstalk | `aws_elastic_beanstalk` | resource-detector | `host.id` | [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms) |
| AWS App Runner | `aws_app_runner` | met de hand | `host.name` | [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms) |
| Google Cloud Run | `gcp_cloud_run` | resource-detector | `faas.instance` | [Google Cloud Run](/docs/telemetry/cloud-gcp-cloud-run) |
| Google App Engine | `gcp_app_engine` | resource-detector | `faas.instance` | [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms) |
| Azure Container Apps | `azure_container_apps` | resource-detector | `azure.container_app.instance.id` | [Azure Container Apps](/docs/telemetry/cloud-azure-container-apps) |
| Azure Container Instances | `azure_container_instances` | met de hand | `host.name` | [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms) |
| Azure App Service | `azure_app_service` | resource-detector | `azure.app_service.instance.id` | [Andere cloudplatforms](/docs/telemetry/cloud-other-platforms) |

- **Resource-detector:** een OpenTelemetry-resource-detector, in de SDK of in de processor `resourcedetection` van de Collector, stelt de attributen `cloud.*` voor je in.
- **Met de hand:** er bestaat geen detector, dus je zet de attributen in `OTEL_RESOURCE_ATTRIBUTES`. De pagina van het platform toont de exacte regel.
- **Azure-detectors weten minder.** De detectors van Container Apps kennen de regio noch het abonnement, en die van App Service voor Node.js en .NET kennen het abonnement niet (die van de Collector wel): stel zelf in wat ontbreekt.
- **Azure-spellingen met een punt werken.** De Azure-detectors voor Node.js en .NET schrijven `azure.container_apps` en `azure.app_service`. OneUptime herschrijft ze bij ontvangst naar de bovenstaande waarden met een underscore.

## Hoe OneUptime een omgeving herkent

Er bestaat één omgeving voor elke combinatie van drie resource-attributen:

| Attribuut | Verplicht | Wat het is |
| ------------------ | -------- | ------------------------------------------------------------------------------------------- |
| `cloud.platform` | Ja | Een van de waarden in [Ondersteunde platforms](#ondersteunde-platforms) |
| `cloud.account.id` | Nee | Het AWS-account-ID, het Google Cloud-project-ID of het Azure-abonnements-ID |
| `cloud.region` | Nee | De regio, zoals `us-east-1`, `us-central1` of `eastus` |

OneUptime voegt de drie met `|` samen tot de **omgevingssleutel**, en noemt de omgeving naar dezelfde waarden, zoals _AWS ECS · us-east-1 · 123456789012_:

```text title="Omgevingssleutels"
aws_ecs|123456789012|us-east-1
gcp_cloud_run|my-project|us-central1
azure_container_apps|00000000-0000-0000-0000-000000000000|eastus
```

> [!IMPORTANT]
> Een ontbrekend deel blijft als leeg segment in de sleutel staan: `aws_ecs||us-east-1`. Een workload die `cloud.account.id` weglaat, komt dus in een andere omgeving terecht dan een workload die het wel instelt. Dat is de gebruikelijke reden dat je twee omgevingen ziet waar je er één verwachtte.

### Instantie-identiteit

Binnen een omgeving krijgt elke draaiende taak, instantie of replica één rij onder **Instanties**. De naam komt van het eerste van deze resource-attributen dat de telemetrie meedraagt:

1. `aws.ecs.task.id`
2. `aws.ecs.task.arn` (ingekort tot het taak-ID)
3. `faas.instance`
4. `azure.container_app.instance.id`
5. `azure.app_service.instance.id`
6. `service.instance.id`
7. `container.id`
8. `host.id`
9. `host.name`

De eigen identiteit van het platform komt bewust eerst. Een sidecar-collector en de SDK van de applicatie zien die allebei, en ze overleeft herstarts. Een SDK verzint meestal een nieuwe `service.instance.id` voor elk proces (de Node.js-SDK doet dat standaard), dus als die als eerste sleutel diende, zou één ECS-taak in twee rijen uiteenvallen. `service.instance.id` wordt gebruikt als het platform zelf geen identiteit instelt. De kolom **Instantie-identiteit** in [Ondersteunde platforms](#ondersteunde-platforms) noemt het attribuut dat een gangbare opzet op elk platform gebruikt.

### Een omgeving toevoegen

De ingestie maakt omgevingen voor je aan, dus je hoeft niets in te typen. Open **App-platforms → Alle omgevingen** en klik op **Cloud-omgeving toevoegen**: kies waar je applicatie draait, en de gids toont de OpenTelemetry-instellingen van dat platform, met je OneUptime-URL en ingestiesleutel al ingevuld. De laatste stap, **Wachten op verbinding**, meldt wanneer de eerste gegevens van de omgeving zijn binnengekomen en linkt ernaar. Wil je een andere naam tonen, kies dan **Details bewerken** op de kaart **Omgevingsdetails** op de pagina **Instellingen** van de omgeving en typ een **Weergavenaam**.

## Apps en implementaties

Elke service die een omgeving draait, is een app ervan, genoemd zoals de console van het platform hem noemt. **App-platforms → Alle apps** toont elke app met de revisie die hij draait en zijn aanvragen, foutpercentage en p95-latentie van het afgelopen uur, en het tabblad **Apps** van een omgeving toont die van haar. Een App Service-app die geen traces stuurt, toont daar in plaats daarvan de cijfers van zijn site uit Azure Monitor: de aanvragen die Azure telde, het aandeel dat met een 5xx-status werd beantwoord, en de gemiddelde responstijd. Hetzelfde doet een app op Container Apps, Cloud Run, App Engine of App Runner, met de cijfers die zijn cloud meet; de aanvragen van een ECS-app komen alleen uit zijn traces.

| Platform | App | Gescheiden door | Revisie |
| --- | --- | --- | --- |
| AWS ECS / Fargate | `aws.ecs.task.family`, anders `service.name` | `aws.ecs.cluster.arn` | `aws.ecs.task.revision`, anders `service.version` of `container.image.tag` |
| AWS Elastic Beanstalk | `service.name` | `deployment.environment.name` | `service.version` |
| AWS App Runner | `service.name` | — | `service.version`, anders `container.image.tag` |
| Google Cloud Run | `faas.name`, anders `service.name` | — | `faas.version`, anders `service.version` |
| Google App Engine | `faas.name`, anders `service.name` | — | `faas.version`, anders `service.version` |
| Azure Container Apps | `service.name` | — | `service.version`, anders `container.image.tag` |
| Azure Container Instances | `service.name` | — | `service.version`, anders `container.image.tag` |
| Azure App Service | `service.name` | `deployment.environment.name` | `service.version` |

Het eerste attribuut dat de telemetrie draagt, geeft de app zijn naam, dus een app op een platform zonder resourcedetector is er ook een, via zijn `service.name`. De `unknown_service` die een SDK rapporteert als er geen `service.name` is ingesteld, geeft geen app een naam.

- **Een revisie die de app nog nooit heeft gedraaid, is een implementatie.** OneUptime legt vast welke revisie hij verving, en wanneer. De eerste revisie die OneUptime ziet, is waar de geschiedenis van de app begint, geen implementatie.
- **Teruggaan is een rollback.** Als de revisie die een app draait 15 minuten niets meldt terwijl een die hij eerder draaide blijft draaien, legt OneUptime een rollback naar die revisie vast.
- **Beide zijn wijzigingen.** Elk is een stippellijn in de grafieken van de app en de omgeving, een regel in de **Feed** van de omgeving en een [wijzigingsgebeurtenis](/docs/telemetry/change-events) die OneUptime AI leest als het een incident in de omgeving onderzoekt. **Recente implementaties** onder **App-platforms → Overzicht** toont de nieuwste.
- **Per app worden hoogstens 12 nieuwe revisies per uur vastgelegd.** Een `service.version` die bij elke build verandert, zou anders elke minuut een implementatie zijn.

De pagina van een app heeft een **Overzicht** met zijn aanvragen, fouten, latentie, instanties en de revisies die nu draaien, een tabblad **Revisies** met de cijfers van elke revisie, de tabbladen **Instanties**, **Logboeken** en **Traces**, gefilterd op de app, en een tabblad **Aanbevelingen** met de monitoren die OneUptime ervoor aanbeveelt: mislukte bewerkingen, foutpieken, verkeer dat stopt en trage aanvragen, gelezen uit de eigen spans van de app en zijn `http.server.request.duration`, elk gekoppeld aan de omgeving van de app. **Waarschuwingen instellen** opent dat tabblad; voor een app waarvan de naam te lang is om zijn telemetrie op te filteren, opent het in plaats daarvan de aanbevolen monitoren van de service van de app, onder **Services**.

Een getal dat de app nooit heeft gestuurd, wordt niet als 0 getoond. De tegels voor aanvragen, foutpercentage en latentie van een app die geen traces heeft gestuurd, tonen **Geen traces ontvangen**, en de tegel **Instanties** van een draaiende app waarvan de telemetrie geen instantie noemt, toont **Niet gerapporteerd**. Tot de app traces, logboeken, een instantie en een versie stuurt, opent zijn **Overzicht** met een **Configuratiecontrole**: een rij voor elke soort telemetrie, **Ontvangen**, **Niet ontvangen** of **Moet worden ingesteld**, en wat er nog bij moet.

Een app die 30 dagen niets stuurt, wordt met zijn revisies verwijderd, net als een revisie die 30 dagen door geen instantie wordt gemeld, tenzij de app hem nog draait. De dagen tellen terug vanaf de laatste telemetrie van de omgeving, dus een omgeving die is stilgevallen houdt haar apps. Bij een zelf gehoste OneUptime stelt `CLOUD_APP_RETENTION_DAYS` die 30 in.

## Wat geen cloud-omgeving is

| Je draait op | Waar het verschijnt | Waarom |
| ------------------------------------------------------------------------------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------- |
| EC2, Compute Engine, Azure VM (`aws_ec2`, `gcp_compute_engine`, `azure_vm`) | **Hosts** | Een virtuele machine is een host. Zie [OpenTelemetry-collector op de host](/docs/telemetry/host-otel-collector) |
| EKS, GKE, AKS, zelfbeheerde Kubernetes | **Kubernetes** | Gerouteerd op de attributen `k8s.*`. Zie [Kubernetes-agent](/docs/telemetry/kubernetes-agent) |
| Lambda, Cloud Functions, Azure Functions (`aws_lambda`, `gcp_cloud_functions`, `azure_functions`) | **Serverless functies** | Gerouteerd op `faas.name`, of op `service.name` bij een `cloud.platform` voor FaaS. Zie [Serverless functies](/docs/telemetry/serverless-functions) |
| Load balancers, buckets, beheerde databases en andere IaaS- of PaaS-resources | **Cloud-resources** | Ontdekt uit de metrieken die Azure Monitor, CloudWatch en Cloud Monitoring publiceren. Zie [Cloud-resources](/docs/telemetry/cloud-resources) |

> [!NOTE]
> Cloud Run en App Engine verschijnen bewust op twee plekken. Hun detector stelt zowel een beheerde `cloud.platform` als `faas.name` in, dus elke service is ook een eigen **Serverless functie**, terwijl de **Cloud-omgeving** elke service in dat project en die regio groepeert. Dezelfde telemetrie wordt onder beide gearchiveerd.

## Een workload koppelen

Elke platformpagina heeft deze stappen met de eigen commando's en consoleschermen van die cloud. In grote lijnen:

:::steps
### De cloud-attributen op je telemetrie zetten

:::tabs
@tab Sidecar-collector
Een tweede container in de taak, instantie of replica. De applicatie exporteert naar `localhost:4318`, en de processor `resourcedetection` van de collector stempelt `cloud.*` op alles wat erdoorheen gaat. De collector bewaart het token, en op ECS verstuurt hij ook CPU en geheugen per taak:

```yaml title="collector.yaml"
processors:
  resourcedetection:
    detectors: [env, ecs] # [env, gcp] on Cloud Run and App Engine; [env, azurecontainerapps] on Container Apps
    timeout: 5s
```
@tab SDK direct
De SDK van de applicatie exporteert rechtstreeks naar OneUptime. Zet de resource-detector van het platform aan in de SDK, zoals `OTEL_NODE_RESOURCE_DETECTORS=env,host,os,aws` in Node.js: elke platformpagina noemt de schakelaar voor elke taal. Er is geen extra container, en geen CPU of geheugen van de container.
:::

### OTLP naar OneUptime exporteren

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

De collector vult `${env:ONEUPTIME_TOKEN}` in vanuit een omgevingsvariabele die het platform vult uit zijn geheimenopslag: Secrets Manager, Secret Manager of de geheimen van Container Apps.
@tab SDK direct
```bash
OTEL_EXPORTER_OTLP_ENDPOINT="https://oneuptime.com/otlp"
OTEL_EXPORTER_OTLP_HEADERS="x-oneuptime-token=YOUR_TELEMETRY_INGESTION_TOKEN"
```
:::

Als je OneUptime zelf host, gebruik dan `https://YOUR-ONEUPTIME-HOST/otlp`.

### De verbinding controleren

```bash
curl -i https://oneuptime.com/otlp/v1/validate \
  -H "x-oneuptime-token: YOUR_TELEMETRY_INGESTION_TOKEN"
```

`200` met `"valid": true` betekent dat het token is geaccepteerd. `401` betekent dat het onbekend, ingetrokken, uitgeschakeld of verlopen is, en de `message` van het antwoord zegt welke van deze. Binnen een minuut na de eerste span, log of metriek verschijnt de omgeving onder **App-platforms → Alle omgevingen**.
:::

> [!TIP]
> Dezelfde stappen staan in het dashboard, met je token al ingevuld: klik onder **App-platforms → Alle omgevingen** op **Cloud-omgeving toevoegen**. Het tabblad **Documentatie** van elke omgeving toont ze ook.

## Wat je krijgt

Het **Overzicht** van een omgeving toont:

- **Aanvragen**, **Foutpercentage** en **p95-latentie**, uit de spans waar aanvragen je services binnenkomen, met grafieken van aanvragen, fouten en geheugen over het tijdsbereik dat je kiest en een stippellijn bij elke implementatie.
- **CPU** en **Geheugen** over de live instanties, en een lijst **Topinstanties op CPU**. Die komen uit de metrieken `container.cpu.utilization` en `container.memory.usage` die de instantie-identiteit meedragen; op ECS uit `ecs.task.cpu.utilized` en `ecs.task.memory.utilized` van de receiver `awsecscontainermetrics`.
- **Instanties**: hoeveel er in de laatste 15 minuten hebben gerapporteerd. Het tabblad **Instanties** heeft één rij per instantie.
- **Apps**: de apps die de omgeving draait, eerst die een blik nodig hebben, met hun aanvragen en fouten van het afgelopen uur.
- De tabbladen **Logboeken**, **Traces** en **Metrieken**, gefilterd op de omgeving.

Een omgeving die nog niets heeft gestuurd, toont **Wachten**. Een omgeving waarvan de telemetrie 15 minuten stopt, toont **Verbinding verbroken**, en de volgende span, log of metriek brengt haar terug naar **Verbonden**. Tijd waarin OneUptime zelf plat lag of een achterstand inhaalde, telt niet mee voor de 15 minuten.

### Labels en eigenaren

- **Uit je telemetrie:** een resource-attribuut zoals `oneuptime.label.team=payments` voegt het label `team:payments` toe aan de omgeving.
- **Uit regels:** **App-platforms → Instellingen → Labelregels** en **Eigenaarsregels** voegen labels en eigenaren toe aan omgevingen die overeenkomen. De regels in Cloud gelden voor de resources in je cloudaccounts, en een regel die is gemaakt voordat de twee werden gesplitst, geldt voor beide. Zie [Label- en eigenaarsregels](/docs/configuration/label-and-owner-rules).

## Problemen oplossen

[Cloud-probleemoplossing](/docs/telemetry/cloud-troubleshooting) loopt elke storing door in de volgorde waarin die optreedt: een omgeving die nooit verschijnt, onder **Hosts** of alleen onder **Serverless functies** belandt, geen instanties of geen CPU en geheugen heeft, **Verbinding verbroken** toont, in tweeën splitst, of met de hand is gemaakt en nooit overeenkomt.

## Volgende stappen

:::cards
- [AWS ECS / Fargate](/docs/telemetry/cloud-aws-ecs): De meest gebruikte opzet, met een volledige taakdefinitie.
- [Cloud-probleemoplossing](/docs/telemetry/cloud-troubleshooting): Wat je controleert als een omgeving ontbreekt of niet klopt.
- [Cloud-resources (IaaS en PaaS)](/docs/telemetry/cloud-resources): Load balancers, buckets en beheerde databases, uit de eigen monitoring van je cloud.
- [Serverless functies](/docs/telemetry/serverless-functions): Lambda, Cloud Functions en Azure Functions.
:::
