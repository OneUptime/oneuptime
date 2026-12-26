# CloudWatch-metrieken en -logboeken streamen

Een gekoppeld AWS-account kan zijn CloudWatch-metrieken en -logboeken via Amazon Data Firehose naar OneUptime streamen. Metrieken komen dan enkele minuten nadat CloudWatch ze heeft binnen, in plaats van bij de volgende leesactie van de koppeling, en CloudWatch Logs komt binnen als OneUptime-logboeken, elk opgeslagen onder de resource waar het over gaat. Eén opdracht in AWS CloudShell zet alles op, en er hoeft niets te draaien.

:::cards
- [Zo werkt het](#zo-werkt-het): Een metriekstream en logabonnementen in elke regio, geleverd door Firehose.
- [Streamen instellen](#streamen-instellen): Kies wat er gestreamd wordt, maak een streamsleutel en voer één opdracht uit.
- [Wat er binnenkomt](#wat-er-binnenkomt): Metrieken bij de resources die ze meten, en logboeken bij de resources waar ze vandaan komen.
- [Wat de stack aanmaakt](#wat-de-stack-aanmaakt): Elke resource en elke machtiging die de opdracht in uw account aanmaakt.
- [Streamen stoppen](#streamen-stoppen): Zet de sleutels uit en verwijder daarna de stacks.
:::

## Zo werkt het

```mermaid title="Van CloudWatch naar OneUptime"
flowchart TB
    metrics["CloudWatch-metrieken"] --> stream["Metriekstream"]
    logs["CloudWatch Logs"] --> filters["Abonnementsfilters"]
    stream --> firehose["Amazon Data Firehose"]
    filters --> firehose
    firehose -->|"HTTPS, met de<br/>streamsleutel"| ou["OneUptime"]
    firehose -.->|"wat het niet<br/>kon leveren"| bucket["S3-bucket"]
```

- **Eén stack in elke regio.** De opdracht implementeert een CloudFormation-stack in elke regio waaruit u streamt. De metriekstream en de abonnementsfilters voor logboeken geven alles door aan twee Firehose-streams, en Firehose levert het via HTTPS aan OneUptime.
- **De streamsleutel zegt van wie het is.** Firehose stuurt de streamsleutel van de koppeling mee met elke levering. De sleutel noemt de koppeling, en daarmee het project: niets in een levering bepaalt waar die wordt weggeschreven. OneUptime bewaart alleen de SHA-256 van de sleutel.
- **De leesacties laten gestreamde metrieken aan de stream over.** Zolang een stream een namespace van een regio levert, lezen en schrijven de leesacties van de koppeling geen belangrijke metriek daarvan meer die de stack van de stream bevat, zodat CloudWatch het lezen van wat de stream stuurt niet meer in rekening brengt en geen datapunt dubbel wordt geteld. Ook de status van een resource en de tegels bovenaan zijn pagina worden op basis van de stream beoordeeld: elke waarde is de statistiek die de leesactie gebruikt, over vijf minuten van de stream, en dus de waarde die een leesactie zou krijgen. Heeft de stream van een regio 10 minuten niets geleverd, dan lezen de leesacties die metrieken weer uit CloudWatch, en de laatste leesactie van de koppeling meldt dat. De belangrijke metrieken die een stream aan hen overlaat, schrijven ze nog wel weg, zoals de dagelijkse grootte van een S3-bucket en die welke een stack die vóór hen is gemaakt niet bevat. De leesacties blijven resources, hun status en hun wijzigingen vinden, en nemen een namespace weer over na 15 minuten zonder levering.
- **Er gaat niets verloren zolang OneUptime het niet kan aannemen.** Firehose verstuurt een geweigerde batch tot een uur lang opnieuw en bewaart die daarna 30 dagen in de S3-bucket van de stack.

## Voordat u begint

- **Een gekoppeld AWS-account.** Koppel het eerst onder **Cloud → Koppelen**: zie [Een cloudaccount koppelen](/docs/telemetry/cloud-accounts).
- **Een Projecteigenaar, Projectbeheerder of Cloudbeheerder.** Alleen zij kunnen een streamsleutel maken en het streamen stoppen.
- **AWS CloudShell in dat account**, aangemeld als iemand die CloudFormation-stacks en IAM-rollen mag aanmaken.
- **Een HTTPS-adres, bij een zelf gehoste OneUptime.** Firehose levert alleen aan `https://`-adressen op poort 443, met een certificaat dat AWS vertrouwt, en het adres moet vanuit AWS bereikbaar zijn.

## Streamen instellen

:::steps
### Het streamvenster openen

Ga naar **Cloud → Koppelen** en kies in de rij van het AWS-account **Metrieken en logboeken streamen**.

### Kiezen wat er gestreamd wordt

**Metrieken** streamt elke kernmetriek van elke resource, één keer per minuut: de metrieken waarmee OneUptime elke resource in grafieken toont en beoordeelt. **Metrieken en logboeken** voegt CloudWatch Logs toe, en **Logboeken** streamt alleen CloudWatch Logs.

Geef voor logboeken de **Loggroepen** op, één per regel, op naam in de **Regio** ernaast of op ARN in hun eigen regio, of kies **Elke loggroep van het account, ook nieuwe**. Eén opdracht abonneert hoogstens 50 loggroepen op naam, in hoogstens 10 regio's.

AWS staat per regio één accountbreed logboekabonnement toe en twee abonnementsfilters per loggroep. Voordat de opdracht iets uitrolt, controleert die beide: als een ander hulpmiddel, zoals een SIEM, het accountbrede abonnement van een regio al gebruikt, of als een loggroep die u noemde niet bestaat of al twee abonnementsfilters heeft, zegt die welke en zet die niets op.

### Een streamsleutel maken

Kies **Streamsleutel maken**. De sleutel wordt alleen deze ene keer getoond, in de opdracht: OneUptime bewaart alleen de SHA-256 ervan.

### De opdracht uitvoeren in AWS CloudShell

Kopieer de opdracht, voer hem uit in AWS CloudShell en wacht tot hij klaar is. Hij schrijft het sjabloon naar `oneuptime-stream.json` en implementeert het in elke regio, met de sleutel als parameter die nooit meer wordt getoond.

### Wachten op de eerste levering

Het venster vraagt om de paar seconden wat er binnen is gekomen. Firehose levert binnen enkele minuten nadat de opdracht klaar is; het venster zegt dan wat er van waar kwam, en de rij van de koppeling zegt **Streamt**.
:::

**Meer velden** bevat de rest:

| Veld | Wat het doet |
| --- | --- |
| **Elke metriek, niet alleen de kernmetrieken** | Streamt elke metriek die CloudWatch voor het account heeft, ook uw eigen. AWS rekent elke metriekupdate af die een stream verstuurt, dus het kan vele malen meer kosten |
| **Regio's** | Waarvandaan te streamen: eerst de regio's waarin de koppeling resources vond. Leeg gelaten streamt de opdracht vanuit de eigen regio van AWS CloudShell. Hoogstens 30 |
| **Elk account van de organisatie** | Voor een koppeling die een AWS Organization leest: de opdracht, uitgevoerd in het beheeraccount, maakt via een StackSet dezelfde stacks ook in elk lidaccount, en in accounts die later lid worden. Alle loggroepen of geen: benoemde loggroepen horen bij één account |
| **Op een andere manier instellen** | De endpoints voor metrieken en logboeken en de sleutel, om de streams met Terraform of de console in te stellen |

**Sjabloon downloaden** slaat het sjabloon op dat de opdracht implementeert, om het op uw eigen manier te implementeren.

## Wat er binnenkomt

| Wat | Waar het terechtkomt |
| --- | --- |
| Metrieken | Bij de cloudresources die ze meten, met de namen en attributen die de leesacties van de koppeling ze geven |
| Logboeken | In de logboekverkenner, onder de telemetriedienst van de koppeling, met het account, de regio en de loggroep als attributen |
| Logboeken van een loggroep die AWS naar een resource noemt | Ook bij die resource: de pagina ervan in Cloud krijgt een tabblad **Logboeken** |
| Logboeken van een App Runner-service, een Elastic Beanstalk-omgeving of een ECS-taak of -cluster | Ook bij de omgeving ervan in App-platforms: het tabblad **Logboeken** |

Een loggroep wordt onder een resource opgeslagen als AWS hem naar een resource noemde:

| Loggroep | Resourcetype |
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

Elk logboek draagt de ID van de resource als `cloud.resource_id`, en de logboeken van een Lambda-functie dragen ook `faas.name`, zodat ze ook bij de functie onder Serverless verschijnen. Een loggroep met een andere naam wordt toch gestreamd, onder zijn account en regio. De ernst van een logboek is die welke het bericht noemt, zoals Lambda, PostgreSQL of MySQL die schrijft.

De logboeken van een App Runner-service, een Elastic Beanstalk-omgeving en een ECS-cluster dragen ook `cloud.platform`, net als die van een ECS-taak, uit de loggroep die de ECS-console `/ecs/<task-definition-family>` noemt, met `aws.ecs.task.family`. Met het account en de regio komen ze zo bij hun omgeving in App-platforms terecht, die met ze verschijnt als nog geen app ernaar heeft gerapporteerd. Ze maken geen app: een app wordt genoemd naar zijn eigen telemetrie, zoals [Cloud-omgevingen](/docs/telemetry/cloud-environments) uitlegt.

## Wat de stack aanmaakt

De stack heet `OneUptimeStream-` gevolgd door de eerste 8 tekens van de ID van de koppeling. Hij geeft OneUptime geen toegang tot uw account: gegevens stromen alleen naar buiten.

| Resource | Wat het mag |
| --- | --- |
| Een CloudWatch-metriekstream, in de indeling OpenTelemetry 1.0 | Alleen records in de Firehose-stream voor metrieken zetten |
| Abonnementsfilters voor logboeken, of één accountbreed abonnementsbeleid voor elke loggroep | Alleen records in de Firehose-stream voor logboeken zetten |
| Twee Firehose-streams, `OneUptime-<suffix>-metrics` en `OneUptime-<suffix>-logs` | Aan OneUptime leveren met GZIP, een buffer van 1 MiB of 60 seconden en een uur aan nieuwe pogingen, en wat ze niet konden leveren in de bucket schrijven |
| Een S3-bucket voor wat niet geleverd kon worden | Openbare toegang geblokkeerd, versleuteld, na 30 dagen geleegd en bewaard wanneer de stack wordt verwijderd |
| Een loggroep, `/aws/kinesisfirehose/OneUptime-<suffix>` | Bevat de eigen leveringsfouten van Firehose en wordt nooit gestreamd |
| Drie IAM-rollen | Elke rol vertrouwt één AWS-dienst van dit account en staat alleen toe wat de rijen hierboven zeggen |

AWS rekent de metriekstream af per metriekupdate die hij verstuurt, en Firehose voor wat het levert. Stream alleen de metrieken en loggroepen die u nodig hebt.

## Streamen stoppen

:::steps
### De sleutels uitzetten

Kies in de rij van het account onder **Cloud → Koppelen** **Streamen stoppen**. Elke streamsleutel van de koppeling werkt meteen niet meer, OneUptime weigert wat de streams leveren, en de koppeling leest weer al haar metrieken volgens haar schema. Wat de streams hebben geleverd, blijft bewaard.

### De stacks verwijderen

De streams blijven in AWS, en AWS rekent ze af, totdat hun stacks zijn verwijderd. Het venster toont de opdracht, voor de regio's waaruit de streams leverden en die waarin de koppeling resources vond:

```bash
for REGION in us-east-1 eu-west-1; do
  aws cloudformation delete-stack --region "$REGION" --stack-name OneUptimeStream-6f1c3a2e
done
```

Voer bij een koppeling die een AWS Organization leest de opdracht van het dialoogvenster uit in het beheeraccount: als de organisatie werd gestreamd, verwijdert hij ook de stacks van elk lidaccount en de StackSet.
:::

Om te wijzigen wat een stack streamt, opent u opnieuw **Metrieken en logboeken streamen**, kiest u **Nieuwe sleutel maken** en voert u de nieuwe opdracht uit. De sleutel die hij vervangt, blijft 24 uur werken, zodat geen levering wordt geweigerd terwijl de stacks worden bijgewerkt. Hoogstens 3 vervangen sleutels werken tegelijk.

Wanneer de rij van het account **Stream bijwerken** zegt, zijn de stacks ervan gemaakt voordat OneUptime elke belangrijke metriek streamde, en tot ze zijn bijgewerkt, leest de koppeling de belangrijke metrieken die ze niet bevatten uit CloudWatch, zodat er geen ontbreekt. Kies deze optie: het venster toont een opdracht die elke stack ter plekke bijwerkt, zonder nieuwe sleutel. Hij leest het eigen sjabloon van de stack terug uit CloudFormation, geeft de metriekstream ervan de huidige filters voor belangrijke metrieken en de Firehose-stream voor metrieken de gemeenschappelijke attributen van het sjabloon, en implementeert het met de sleutel die de stack al heeft, zodat de stack zijn loggroepen houdt. Hij heeft `jq` nodig, dat AWS CloudShell heeft. Voer hem bij een koppeling die een AWS Organization leest uit in het beheeraccount: hij werkt de StackSet bij, en daarmee ook de stacks van elk lidaccount. AWS herstart een metriekstream waarvan de filters veranderen, en stuurt alleen de datapunten die daarna komen.

## Op een andere manier instellen

Geef elke Firehose-stream een HTTP-endpointbestemming met deze waarden, en de metriekstream de uitvoerindeling OpenTelemetry 1.0:

| Instelling | Waarde |
| --- | --- |
| Metriek-endpoint | `https://oneuptime.com/telemetry/aws-firehose/v1/metrics` |
| Logboek-endpoint | `https://oneuptime.com/telemetry/aws-firehose/v1/logs` |
| Toegangssleutel | De streamsleutel, verstuurd als `X-Amz-Firehose-Access-Key` |
| Inhoudscodering | `GZIP` |
| Buffer | 1 MiB of 60 seconden |
| Duur van nieuwe pogingen | 3600 seconden, met een S3-bucket voor wat niet geleverd kon worden |
| Gemeenschappelijke attributen | Op de Firehose-stream voor metrieken `oneuptime-stream-template` ingesteld op `3` en `oneuptime-stream-metrics` ingesteld op `key`, of `all` voor een stream van elke metriek. Alleen als de filters van de metriekstream die van het sjabloon zijn, te kopiëren uit **Sjabloon downloaden** |

Vervang bij een zelf gehoste OneUptime `https://oneuptime.com` door het HTTPS-adres van uw OneUptime. Het metriek-endpoint neemt ook een metriekstream in de JSON-indeling aan. Zonder de gemeenschappelijke attributen neemt OneUptime van een metriekstream die zo is ingericht aan dat hij alleen de belangrijke metrieken bevat waarmee de streams begonnen, en leest het de overige uit CloudWatch. Met die attributen laat het elke belangrijke metriek die het sjabloon bevat aan de stream over, zoals bij een stack die de opdracht heeft gemaakt.

OneUptime beantwoordt elke levering zoals Firehose verwacht:

| Antwoord | Wanneer | Wat Firehose doet |
| --- | --- | --- |
| `200` | De levering is aangenomen, of was al eerder aangenomen | Gaat verder |
| `400` | Het is geen Firehose-levering die OneUptime kan lezen, zoals een waarvan de inhoud niet de JSON van Firehose is | Verstuurt hem tot een uur lang opnieuw |
| `401` | De sleutel is niet een van de sleutels van de koppeling | Verstuurt hem tot een uur lang opnieuw |
| `402` | Het project kan niet voor telemetrie worden gefactureerd | Verstuurt hem tot een uur lang opnieuw |
| `403` | De koppeling staat uit, of het project kan geen telemetrie aannemen | Verstuurt hem tot een uur lang opnieuw |
| `413` | Het verzoek is groter dan 4 MiB, wordt uitgepakt groter dan 32 MiB, of zijn records nemen meer dan 256 MiB geheugen in | Bewaart hem in de bucket |
| `429` | De streams van de koppeling verstuurden meer dan 600 leveringen in een minuut, of OneUptime slaat eerder verstuurde telemetrie nog op | Verstuurt hem later opnieuw |

## Problemen oplossen

:::details Het venster blijft wachten op de eerste levering
Controleer of de opdracht in elke regio zonder fouten klaar is: `aws cloudformation describe-stacks --stack-name OneUptimeStream-6f1c3a2e` toont de status van de stack. Een metriekstream levert alleen metrieken die CloudWatch heeft, dus een regio zonder resources verstuurt niets. Controleer bij een zelf gehoste OneUptime of AWS het adres via HTTPS op poort 443 bereikt.
:::

:::details De koppeling zegt Stream geweigerd
Het venster en de tooltip van de rij zeggen waarom. Een verkeerde sleutel betekent dat de stacks draaien met een sleutel die niet meer werkt: maak een nieuwe sleutel en voer de opdracht opnieuw uit. Firehose blijft versturen wat het vasthoudt, en dat wordt aangenomen zodra de sleutel klopt.
:::

:::details De opdracht zegt `Nothing was set up`
De regels erboven zeggen waarom, elk met de regio of loggroep. Gebruikt een ander hulpmiddel het accountbrede logboekabonnement van een regio, noem dan in plaats daarvan de loggroepen om te streamen, of verwijder het beleid van dat hulpmiddel. Heeft een loggroep al twee abonnementsfilters, verwijder er dan een of laat de groep weg. Bestaat de loggroep niet, controleer dan de naam en de regio, of geef de ARN op. Voer de opdracht daarna opnieuw uit.
:::

:::details De logboeken van een Lambda-functie verschijnen niet op haar pagina
De pagina toont de logboeken van de loggroep die naar de functie is genoemd, `/aws/lambda/<function>`. Een functie die naar een loggroep met een andere naam schrijft, streamt haar logboeken alleen onder haar account en regio.
:::

## Volgende stappen

:::cards
- [Een cloudaccount koppelen](/docs/telemetry/cloud-accounts): Wat een koppeling leest, en hoe vaak.
- [Cloud-resources (IaaS en PaaS)](/docs/telemetry/cloud-resources): Elk resourcetype dat OneUptime herkent.
- [Logboekverkenner](/docs/telemetry/logs-explorer): Doorzoek en filter wat de streams hebben geleverd.
:::
