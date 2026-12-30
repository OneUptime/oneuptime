# Stream CloudWatch-metrikker og -logge

En forbundet AWS-konto kan streame sine CloudWatch-metrikker og -logge til OneUptime via Amazon Data Firehose. Metrikker ankommer så få minutter efter, at CloudWatch har dem, i stedet for ved forbindelsens næste læsning, og CloudWatch Logs ankommer som OneUptime-logge, hver arkiveret under den ressource, den handler om. Én kommando i AWS CloudShell sætter det hele op, og der er intet at køre.

:::cards
- [Sådan virker det](#sådan-virker-det): En metrikstrøm og logabonnementer i hver region, leveret af Firehose.
- [Sæt streaming op](#sæt-streaming-op): Vælg, hvad der skal streames, opret en streamnøgle og kør én kommando.
- [Hvad der ankommer](#hvad-der-ankommer): Metrikker på de ressourcer, de måler, og logge på de ressourcer, de kommer fra.
- [Hvad stakken opretter](#hvad-stakken-opretter): Hver ressource og hver tilladelse, kommandoen opretter i din konto.
- [Stop streaming](#stop-streaming): Slå nøglerne fra, og slet derefter stakkene.
:::

## Sådan virker det

```mermaid title="Fra CloudWatch til OneUptime"
flowchart TB
    metrics["CloudWatch-metrikker"] --> stream["Metrikstrøm"]
    logs["CloudWatch Logs"] --> filters["Abonnementsfiltre"]
    stream --> firehose["Amazon Data Firehose"]
    filters --> firehose
    firehose -->|"HTTPS, med<br/>streamnøglen"| ou["OneUptime"]
    firehose -.->|"det, den ikke<br/>kunne levere"| bucket["S3-bucket"]
```

- **Én stak i hver region.** Kommandoen udruller en CloudFormation-stak i hver region, du streamer fra. Dens metrikstrøm og abonnementsfiltre for logge giver alt videre til to Firehose-strømme, og Firehose leverer det til OneUptime over HTTPS.
- **Streamnøglen siger, hvis det er.** Firehose sender forbindelsens streamnøgle med hver levering. Nøglen navngiver forbindelsen og dermed projektet: intet i en levering afgør, hvor den skrives. OneUptime gemmer kun nøglens SHA-256.
- **Læsningerne overlader streamede metrikker til streamen.** Så længe en stream leverer et navnerum i en region, holder forbindelsens læsninger op med at læse og skrive hver vigtig metrik i det, som streamens stak indeholder, så CloudWatch ikke længere tager betaling for at læse det, streamen sender, og intet datapunkt tælles to gange. En ressources tilstand og felterne øverst på dens side bedømmes også ud fra streamen: hver værdi er den statistik, læsningen bruger, over fem af streamens minutter, så det er den værdi, en læsning ville få. Når en regions stream ikke har leveret noget i 10 minutter, henter læsningerne igen disse metrikker fra CloudWatch, og forbindelsens seneste læsning siger det. De skriver stadig de vigtige metrikker, en stream overlader til dem, såsom en S3-buckets daglige størrelse og dem, en stak oprettet før dem ikke indeholder. Læsningerne bliver ved med at finde ressourcer, deres tilstand og deres ændringer, og tager et navnerum tilbage efter 15 minutter uden levering.
- **Intet går tabt, mens OneUptime ikke kan tage imod det.** Firehose sender en afvist batch igen i op til en time og gemmer den derefter i 30 dage i stakkens S3-bucket.

## Før du begynder

- **En forbundet AWS-konto.** Forbind den først under **Cloud → Forbind**: se [Forbind en cloudkonto](/docs/telemetry/cloud-accounts).
- **En Projektejer, Projektadministrator eller Cloudadministrator.** Kun de kan oprette en streamnøgle og stoppe streaming.
- **AWS CloudShell i den konto**, logget ind som en, der må oprette CloudFormation-stakke og IAM-roller.
- **En HTTPS-adresse, på en selvhostet OneUptime.** Firehose leverer kun til `https://`-adresser på port 443, med et certifikat, som AWS stoler på, og adressen skal kunne nås fra AWS.

## Sæt streaming op

:::steps
### Åbn streamingdialogen

Gå til **Cloud → Forbind**, og vælg **Stream metrikker og logge** i AWS-kontoens række.

### Vælg, hvad der skal streames

**Metrikker** streamer hver nøglemetrik for hver ressource, én gang i minuttet: de metrikker, OneUptime viser i diagrammer og bedømmer hver ressource ud fra. **Metrikker og logge** tilføjer CloudWatch Logs, og **Protokoller** streamer kun CloudWatch Logs.

Til logge angiver du **Loggrupper**, én pr. linje, med navn i **Region** ved siden af eller med ARN i deres egen region, eller du vælger **Alle kontoens loggrupper, også nye**. Én kommando abonnerer på højst 50 loggrupper med navn, i højst 10 regioner.

AWS tillader ét kontodækkende logabonnement pr. region og to abonnementsfiltre pr. loggruppe. Før kommandoen udruller noget, tjekker den begge dele: hvis et andet værktøj, fx en SIEM, allerede har en regions kontodækkende abonnement, eller en loggruppe, du har angivet, ikke findes eller allerede har to abonnementsfiltre, siger den hvilken og sætter intet op.

### Opret en streamnøgle

Vælg **Opret en streamnøgle**. Nøglen vises kun denne ene gang, i kommandoen: OneUptime gemmer kun dens SHA-256.

### Kør kommandoen i AWS CloudShell

Kopiér kommandoen, kør den i AWS CloudShell, og vent på, at den bliver færdig. Den skriver skabelonen til `oneuptime-stream.json` og udruller den i hver region, med nøglen som en parameter, der aldrig vises igen.

### Vent på den første levering

Dialogen spørger med få sekunders mellemrum, hvad der er ankommet. Firehose leverer inden for få minutter, efter at kommandoen er færdig; dialogen siger så, hvad der kom hvorfra, og forbindelsens række siger **Streamer**.
:::

**Flere felter** rummer resten:

| Felt | Hvad det gør |
| --- | --- |
| **Alle metrikker, ikke kun nøglemetrikkerne** | Streamer alle metrikker, CloudWatch har for kontoen, også dine egne. AWS fakturerer hver metrikopdatering, en stream sender, så det kan koste mange gange mere |
| **Regioner** | Hvorfra der streames: til at begynde med de regioner, hvor forbindelsen fandt ressourcer. Står feltet tomt, streamer kommandoen fra AWS CloudShells egen region. Højst 30 |
| **Alle konti i organisationen** | For en forbindelse, der læser en AWS Organization: kommandoen, kørt i administrationskontoen, opretter også de samme stakke i hver medlemskonto gennem et StackSet, og i konti, der kommer med senere. Alle loggrupper eller ingen: navngivne loggrupper hører til én konto |
| **Sæt det op på en anden måde** | Endepunkterne for metrikker og logge og nøglen, til at sætte streamsne op med Terraform eller konsollen |

**Download skabelonen** gemmer den skabelon, kommandoen udruller, så du kan udrulle den på din egen måde.

## Hvad der ankommer

| Hvad | Hvor det havner |
| --- | --- |
| Metrikker | På de cloudressourcer, de måler, med de navne og attributter, forbindelsens læsninger giver dem |
| Logge | I protokoludforskeren, under forbindelsens telemetritjeneste, med konto, region og loggruppe som attributter |
| Logge fra en loggruppe, som AWS navngiver efter en ressource | Også på den ressource: dens side i Cloud får en fane **Protokoller** |
| Logge fra en App Runner-tjeneste, et Elastic Beanstalk-miljø eller en ECS-opgave eller -klynge | Også på dens miljø i App-platforme: fanen **Protokoller** |

En loggruppe arkiveres under en ressource, når AWS har navngivet den efter en:

| Loggruppe | Ressourcetype |
| --- | --- |
| `/aws/lambda/<function>` | `AWS::Lambda::Function` |
| `/aws/rds/instance/<instance>/<log>` | `AWS::RDS::DBInstance` |
| `/aws/rds/cluster/<cluster>/<log>` | `AWS::RDS::DBCluster` |
| `/aws/docdb/<cluster>/<log>` | `AWS::DocDB::DBCluster` |
| `/aws/neptune/<cluster>/<log>` | `AWS::Neptune::DBCluster` |
| `/aws/redshift/cluster/<cluster>/<log>` | `AWS::Redshift::Cluster` |
| `/aws/OpenSearchService/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/aes/domains/<domain>/<log>` | `AWS::OpenSearchService::Domain` |
| `/aws/apprunner/<service>/<service-id>/<log>` | `AWS::AppRunner::Service` |
| `/aws/elasticbeanstalk/<environment>/<log>` | `AWS::ElasticBeanstalk::Environment` |
| `/aws/ecs/containerinsights/<cluster>/performance` | `AWS::ECS::Cluster` |
| `/aws/vendedlogs/states/<state-machine>-Logs` | `AWS::StepFunctions::StateMachine` |

Hver log bærer ressourcens ID som `cloud.resource_id`, og en Lambda-funktions logge bærer også `faas.name`, så de også vises på funktionen under Serverless. En loggruppe med et andet navn streames alligevel, under sin konto og region. En logs alvorsgrad er den, dens besked angiver, sådan som Lambda, PostgreSQL eller MySQL skriver den.

Logge fra en App Runner-tjeneste, et Elastic Beanstalk-miljø og en ECS-klynge bærer også `cloud.platform`, og det gør en ECS-opgaves logge også, fra den loggruppe, ECS-konsollen kalder `/ecs/<task-definition-family>`, med `aws.ecs.task.family`. Med kontoen og regionen havner de dermed på deres miljø i App-platforme, som dukker op med dem, hvis ingen app har rapporteret til det endnu. De laver ingen app: en app navngives efter sin egen telemetri, som [Cloud-miljøer](/docs/telemetry/cloud-environments) forklarer.

## Hvad stakken opretter

Stakken hedder `OneUptimeStream-` efterfulgt af de første 8 tegn i forbindelsens ID. Den giver OneUptime ingen adgang til din konto: data flyder kun ud.

| Ressource | Hvad den må |
| --- | --- |
| En CloudWatch-metrikstrøm i formatet OpenTelemetry 1.0 | Kun lægge poster i Firehose-strømmen for metrikker |
| Abonnementsfiltre for logge, eller én kontodækkende abonnementspolitik for hver loggruppe | Kun lægge poster i Firehose-strømmen for logge |
| To Firehose-strømme, `OneUptime-<suffix>-metrics` og `OneUptime-<suffix>-logs` | Levere til OneUptime med GZIP, en buffer på 1 MiB eller 60 sekunder og en times genforsøg, og skrive det, de ikke kunne levere, i bucketen |
| En S3-bucket til det, der ikke kunne leveres | Offentlig adgang blokeret, krypteret, tømt efter 30 dage og bevaret, når stakken slettes |
| En loggruppe, `/aws/kinesisfirehose/OneUptime-<suffix>` | Rummer Firehoses egne leveringsfejl og streames aldrig |
| Tre IAM-roller | Hver stoler på én AWS-tjeneste i denne konto og tillader kun det, rækkerne ovenfor siger |

AWS fakturerer metrikstrømmen for hver metrikopdatering, den sender, og Firehose for det, den leverer. Stream kun de metrikker og loggrupper, du har brug for.

## Stop streaming

:::steps
### Slå nøglerne fra

Vælg **Stop streamingen** i kontoens række under **Cloud → Forbind**. Alle forbindelsens streamnøgler holder straks op med at virke, OneUptime afviser det, streamsne leverer, og forbindelsen læser igen alle sine metrikker efter sin tidsplan. Det, streamsne har leveret, bliver.

### Slet stakkene

Streamsne bliver i AWS, og AWS fakturerer dem, indtil deres stakke er slettet. Dialogen viser kommandoen, for de regioner, streamsne leverede fra, og dem, hvor forbindelsen fandt ressourcer:

```bash
for REGION in us-east-1 eu-west-1; do
  aws cloudformation delete-stack --region "$REGION" --stack-name OneUptimeStream-6f1c3a2e
done
```

For en forbindelse, der læser en AWS Organization, skal du køre dialogens kommando i administrationskontoen: Hvis organisationen blev streamet, sletter den også hver medlemskontos stakke og StackSettet.
:::

For at ændre, hvad en stak streamer, åbner du **Stream metrikker og logge** igen, vælger **Opret en ny nøgle** og kører den nye kommando. Den nøgle, den erstatter, virker i 24 timer endnu, så ingen levering afvises, mens stakkene opdateres. Højst 3 erstattede nøgler virker på én gang.

Når kontoens række viser **Opdater streamen**, blev dens stakke oprettet, før OneUptime streamede alle vigtige metrikker, og indtil de er opdateret, læser forbindelsen de vigtige metrikker, de ikke indeholder, fra CloudWatch, så ingen mangler. Vælg denne mulighed: dialogen viser en kommando, der opdaterer hver stak på stedet, uden en ny nøgle. Den læser stakkens egen skabelon tilbage fra CloudFormation, giver dens metrikstrøm dagens filtre for vigtige metrikker og dens Firehose-strøm for metrikker skabelonens fælles attributter og udruller den med den nøgle, den har, så stakken beholder sine loggrupper. Den kræver `jq`, som AWS CloudShell har. For en forbindelse, der læser en AWS Organization, skal du køre den i administrationskontoen: den opdaterer StackSettet og dermed også hver medlemskontos stakke. AWS genstarter en metrikstrøm, hvis filtre ændres, og sender kun de datapunkter, der kommer bagefter.

## Sæt det op på en anden måde

Giv hver Firehose-strøm en HTTP-endepunktsdestination med disse værdier, og metrikstrømmen outputformatet OpenTelemetry 1.0:

| Indstilling | Værdi |
| --- | --- |
| Endepunkt for metrikker | `https://oneuptime.com/telemetry/aws-firehose/v1/metrics` |
| Endepunkt for logge | `https://oneuptime.com/telemetry/aws-firehose/v1/logs` |
| Adgangsnøgle | Streamnøglen, sendt som `X-Amz-Firehose-Access-Key` |
| Indholdskodning | `GZIP` |
| Buffer | 1 MiB eller 60 sekunder |
| Varighed af genforsøg | 3600 sekunder, med en S3-bucket til det, der ikke kunne leveres |
| Fælles attributter | På Firehose-strømmen for metrikker sættes `oneuptime-stream-template` til `3` og `oneuptime-stream-metrics` til `key`, eller `all` for en stream af alle metrikker. Kun når metrikstrømmens filtre er skabelonens, som du kan kopiere fra **Download skabelonen** |

På en selvhostet OneUptime erstatter du `https://oneuptime.com` med din OneUptimes HTTPS-adresse. Endepunktet for metrikker tager også imod en metrikstrøm i JSON-formatet. Uden de fælles attributter går OneUptime ud fra, at en metrikstrøm sat op på denne måde kun indeholder de vigtige metrikker, som streams begyndte med, og læser de øvrige fra CloudWatch. Med dem overlader OneUptime hver vigtig metrik, skabelonen indeholder, til streamen, som det gør for en stak, kommandoen har oprettet.

OneUptime besvarer hver levering, som Firehose forventer:

| Svar | Hvornår | Hvad Firehose gør |
| --- | --- | --- |
| `200` | Leveringen blev taget imod, eller den var taget imod før | Fortsætter |
| `400` | Det er ikke en Firehose-levering, OneUptime kan læse, f.eks. en, hvis indhold ikke er Firehoses JSON | Sender den igen i op til en time |
| `401` | Nøglen er ikke en af forbindelsens nøgler | Sender den igen i op til en time |
| `402` | Projektet kan ikke faktureres for telemetri | Sender den igen i op til en time |
| `403` | Forbindelsen er slået fra, eller projektet kan ikke tage imod telemetri | Sender den igen i op til en time |
| `413` | Anmodningen er større end 4 MiB, den fylder pakket ud mere end 32 MiB, eller dens poster fylder mere end 256 MiB i hukommelsen | Gemmer den i bucketen |
| `429` | Forbindelsens streams sendte mere end 600 leveringer på et minut, eller OneUptime er stadig ved at gemme telemetri, der blev sendt tidligere | Sender den igen senere |

## Fejlfinding

:::details Dialogen venter stadig på den første levering
Tjek, at kommandoen blev færdig i hver region uden fejl: `aws cloudformation describe-stacks --stack-name OneUptimeStream-6f1c3a2e` viser stakkens status. En metrikstrøm leverer kun metrikker, CloudWatch har, så en region uden ressourcer sender intet. På en selvhostet OneUptime skal du tjekke, at AWS når dens adresse over HTTPS på port 443.
:::

:::details Forbindelsen siger Stream afvist
Dialogen og rækkens værktøjstip siger hvorfor. En forkert nøgle betyder, at stakkene kører med en nøgle, der ikke virker længere: opret en ny nøgle, og kør kommandoen igen. Firehose bliver ved med at sende det, den holder på, og det tages imod, så snart nøglen er rigtig.
:::

:::details Kommandoen siger `Nothing was set up`
Linjerne over den siger hvorfor, hver med sin region eller loggruppe. Når et andet værktøj har en regions kontodækkende logabonnement, så angiv i stedet de loggrupper, der skal streames, eller fjern det værktøjs politik. Når en loggruppe allerede har to abonnementsfiltre, så fjern et af dem eller udelad gruppen. Når loggruppen ikke findes, så tjek dens navn og region, eller angiv dens ARN. Kør derefter kommandoen igen.
:::

:::details En Lambda-funktions logge vises ikke på dens side
Siden viser loggene fra den loggruppe, der er navngivet efter funktionen, `/aws/lambda/<function>`. En funktion, der skriver til en loggruppe med et andet navn, streamer kun sine logge under sin konto og region.
:::

## Næste trin

:::cards
- [Forbind en cloudkonto](/docs/telemetry/cloud-accounts): Hvad en forbindelse læser, og hvor ofte.
- [Cloud-ressourcer (IaaS og PaaS)](/docs/telemetry/cloud-resources): Hver ressourcetype, OneUptime genkender.
- [Protokoludforsker](/docs/telemetry/logs-explorer): Søg i og filtrér det, streamsne har leveret.
:::
