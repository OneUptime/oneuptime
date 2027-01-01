# Gegevensbewaring

OneUptime bewaart uw logboeken, traces, metrieken en profielen een aantal dagen en verwijdert ze daarna: 15 dagen, tenzij u dat wijzigt. Deze pagina laat zien hoe dat aantal wordt bepaald, hoe u het voor het hele project wijzigt, en hoe u een deel van de telemetrie langer of korter bewaart dan de rest.

:::cards
- [Hoe lang telemetrie wordt bewaard](#hoe-lang-telemetrie-wordt-bewaard): De volgorde waarin OneUptime de instellingen leest.
- [De bewaring van het project wijzigen](#de-bewaring-van-het-project-wijzigen): Eén getal voor al uw telemetrie.
- [Een deel van de telemetrie langer of korter bewaren](#een-deel-van-de-telemetrie-langer-of-korter-bewaren): Per type, ernst, status of service.
- [Wat bewaring kost](#wat-bewaring-kost): Facturering op OneUptime Cloud, schijfruimte bij zelf hosten.
:::

## Hoe lang telemetrie wordt bewaard

Elke logboekregel, span, elk metriekpunt en elk profielmonster krijgt zijn bewaartermijn bij aankomst. OneUptime berekent hoeveel dagen het moet worden bewaard, voorziet het van de datum waarop het verloopt, en verwijdert het na die datum. De meest specifieke instelling wint:

```mermaid title="Welke instelling bepaalt hoe lang een record wordt bewaard"
flowchart TB
    arrive["Een logboekregel,<br/>span of metriekpunt<br/>komt binnen"] --> resource{"Ingesteld op zijn<br/>service of resource?"}
    resource -->|"Nee"| byType{"Ingesteld op het<br/>project voor<br/>dit type?"}
    byType -->|"Nee"| projectDefault["Standaard van het<br/>project: 15 dagen,<br/>tenzij gewijzigd"]
    resource -->|"Ja"| stamped["Voorzien van een<br/>vervaldatum: aankomst<br/>plus de dagen"]
    byType -->|"Ja"| stamped
    projectDefault --> stamped
    stamped --> deleted["Verwijderd na<br/>die datum"]
```

Volledig uitgeschreven leest OneUptime deze instellingen in deze volgorde, en de eerste die is ingesteld, beslist:

| Volgorde | Instelling | Waar ze wordt ingesteld |
| --- | --- | --- |
| 1 | Dagen voor één logboekernst of spanstatus, voor één service of resource | **Bewaring per telemetrietype**, onder **Meer instellingen** op de pagina **Instellingen** ervan |
| 2 | Dagen voor één soort telemetrie, voor één service of resource | Dezelfde kaart |
| 3 | Dagen voor alles van één service of resource | **Bewaartermijn telemetriegegevens**, onder **Meer instellingen** op dezelfde pagina |
| 4 | Dagen voor één logboekernst of spanstatus, voor het project | **Bewaring per telemetrietype**, onder **Meer instellingen** op **Gegevensbewaring** |
| 5 | Dagen voor één soort telemetrie, voor het project | Dezelfde kaart |
| 6 | Dagen voor al het andere | **Standaardbewaring (dagen)**, op **Gegevensbewaring** |

- **Instellingen 1 tot en met 5 zijn bewaringsoverschrijvingen.** Ze maken deel uit van de [Enterprise Edition](/docs/self-hosted/enterprise), en van het Scale-abonnement op OneUptime Cloud. Zonder deze overschrijvingen wordt elk record bewaard volgens de standaard van het project.
- **Een wijziging geldt voor nieuwe telemetrie.** Een record houdt de datum waarmee het is voorzien: een kortere bewaring verwijdert het niet eerder, en een langere bewaart het niet langer. Nieuwe records volgen een wijziging binnen ongeveer vijf minuten.
- **Uitzonderingen volgen waarin ze zijn gevonden.** Een uitzondering wordt even lang bewaard als de span of logboekregel waar ze vandaan komt. Session Replays hebben een eigen bewaring: zie [Andere gegevens met een eigen bewaring](#andere-gegevens-met-een-eigen-bewaring).
- **Beveiligingsgebeurtenissen worden op dezelfde manier bewaard.** Detectieregels, Uitvoeren op eerdere gebeurtenissen en hunts lezen alleen zo ver terug als beveiligingsgebeurtenissen worden bewaard, en zeggen het waar ze meer nodig zouden hebben: zie [Beveiligingsgebeurtenissen](/docs/telemetry/security-events).
- **Serverbrede maximale bewaring.** Op een zelfgehoste installatie kan de instantiebeheerder **Maximale telemetriebewaring (dagen)** en **Standaard telemetriebewaring (dagen)** instellen in het Admin Dashboard (met optionele uitzonderingen per project). Nieuwe records overschrijden het geldende maximum nooit, terwijl opgeslagen instellingen ongewijzigd blijven.
- **Hoogstens tien jaar.** Geen enkele instelling bewaart telemetrie langer dan 3.650 dagen: OneUptime weigert een hoger getal en telt een eerder opgeslagen getal als 3.650.

## Voordat u begint

- **Een rol die het project wijzigt.** Projecteigenaar of Projectbeheerder wijzigen de bewaring van het project. De bewaring van een service of resource vraagt de rol die de andere instellingen ervan wijzigt.
- **Voor overschrijvingen, de Enterprise Edition of het Scale-abonnement.** Een zelfgehoste installatie heeft een Enterprise-licentie nodig, en een OneUptime Cloud-project het Scale-abonnement of hoger. De standaardbewaring van het project zit in elke editie en elk abonnement.

## De bewaring van het project wijzigen

:::steps
### Gegevensbewaring openen

Ga naar **Projectinstellingen → Telemetrie & APM → Gegevensbewaring**. **Telemetrie & APM** staat in het zijmenu eerst ingeklapt: klik erop om het te openen. De kaart **Bewaartermijn telemetriegegevens** toont de **Standaardbewaring (dagen)**.

### Het aantal dagen instellen

Klik op **Bewaarinstellingen bewerken**, voer het aantal dagen in, minstens 1, en klik op **Wijzigingen opslaan**.
:::

Het nieuwe getal geldt voor elk record dat vanaf dan binnenkomt en geen eigen overschrijving heeft.

## Een deel van de telemetrie langer of korter bewaren

Overschrijvingen bewaren wat u nodig hebt langer en de rest korter: foutlogboeken een kwartaal, bijvoorbeeld, en debuglogboeken een paar dagen.

### Voor het hele project

Onder de standaard, ingeklapt onder **Meer instellingen**, stelt de kaart **Bewaring per telemetrietype** dagen in voor elk soort telemetrie. Klik op **Overschrijvingen bewerken**, vul de velden in die u nodig hebt, en laat de rest leeg:

| Type | Velden |
| --- | --- |
| Logboeken | **Standaard voor logs (dagen)**, en één veld voor elke logboekernst |
| Traces | **Standaard voor traces (dagen)**, en één veld voor elke spanstatus: Fout, Ok en Niet ingesteld |
| Metrieken | **Standaard voor metrieken (dagen)** |
| Profielen | **Standaard voor profielen (dagen)** |

Een leeg veld valt terug op de volgende instelling in de volgorde hierboven, dus een ernstniveau zonder eigen dagen bewaart zijn logboeken volgens de standaard voor logboeken.

### Voor één service of resource

Open de pagina **Instellingen** van de service of resource, en dan **Meer instellingen**. De kaart **Bewaartermijn telemetriegegevens** bevat **Telemetriegegevens bewaren gedurende (dagen)**, één getal voor alles wat hij stuurt, en de kaart **Bewaring per telemetrietype** heeft dezelfde velden als die van het project. Laat een veld leeg om de instellingen van het project te gebruiken.

Services, hosts, Kubernetes-clusters, Docker- en Podman-hosts, Docker Swarm-, Proxmox- en Ceph-clusters, opslagarrays, vCenters, databases, serverless functies, cloud-omgevingen, RUM-applicaties en IoT-vloten hebben allemaal deze kaarten. Zie [Services](/docs/telemetry/services#een-service-wijzigen) voor de pagina **Instellingen** van een service.

### Als het abonnement of de licentie geen overschrijvingen meer omvat

- **Op een zelfgehoste installatie** gelden overschrijvingen niet meer zodra de Enterprise-proefperiode of de respijtperiode afloopt zonder licentie. Nieuwe telemetrie wordt bewaard volgens de standaard van het project, de kaarten worden alleen-lezen, en niets wat u hebt ingesteld wordt verwijderd: activeer een licentie en ze gelden weer. Zie [Enterprise Edition](/docs/self-hosted/enterprise#als-een-licentie-verloopt-of-ontbreekt).
- **Op OneUptime Cloud** blijft een overschrijving die een proefperiode of een hoger abonnement liet staan, gelden onder het Scale-abonnement, en telemetrie wordt gefactureerd voor de dagen die ze instelt. U kunt haar op elk abonnement verwijderen: klik op **Overschrijving verwijderen** onder de upgradekaart. Die van het project staat onder **Meer instellingen** op **Gegevensbewaring**, en die van een service of resource onder **Meer instellingen** op de pagina **Instellingen** ervan. Zet via de API `telemetryRetentionConfig` op `null`, en bij een service of resource ook `retainTelemetryDataForDays`. Een overschrijving opnieuw instellen, ook met minder dagen, vraagt het Scale-abonnement.

## Andere gegevens met een eigen bewaring

| Gegevens | Bewaard gedurende | Waar u dat wijzigt |
| --- | --- | --- |
| Session Replays | 7 dagen, tenzij gewijzigd | Het replaybeleid van de RUM-applicatie: zie [Applicaties beheren](/docs/rum/applications#bewaring-van-sessieherhalingen). |
| Monitorlogboeken, één rij per controle | 1 dag, tenzij gewijzigd | Op een zelfgehoste installatie, **Logbewaring van monitor (dagen)** in het Admin Dashboard |
| Monitormetrieken, en de metrieken die SLO's vastleggen | 30 dagen, tenzij gewijzigd | Op een zelfgehoste installatie, **Metriekbewaring van monitor (dagen)** in het Admin Dashboard |
| [Telemetriegebruik](/docs/telemetry/usage), één telling per resource, signaal en dag | 120 dagen, tenzij gewijzigd | Op een zelfgehoste installatie, **Bewaring van telemetriegebruik (dagen)** in het Admin Dashboard |
| Opgeloste incidenten en waarschuwingen, met hun tijdlijnen, notities en bestanden | Tot het project een periode kiest | **Incidenten → Instellingen → Gegevensbewaring** en **Waarschuwingen → Instellingen → Gegevensbewaring**: zie [Gegevensbewaring](/docs/incidents/settings#gegevensbewaring). Op een zelfgehoste installatie houdt **Maximaal bewaren** in het Admin Dashboard alle projecten aan een limiet |
| Meldingslogboeken: e-mails, sms'jes, oproepen, pushmeldingen, webhooks en WhatsApp-, Telegram- en werkruimteberichten | 30 dagen, tenzij gewijzigd; 3 dagen op OneUptime Cloud | Op een zelfgehoste installatie, **Meldingslogboeken** in het Admin Dashboard |
| Uitvoeringslogboeken: workflow-uitvoeringen, uitvoeringen van bereikbaarheidsbeleid en de oproepen die ze verstuurden, uitvoeringen van datapijplijnen en AI-logboeken | 90 dagen, tenzij gewijzigd; op OneUptime Cloud 30 dagen, en 90 voor uitvoeringen van datapijplijnen | Op een zelfgehoste installatie, **Uitvoeringslogboeken** in het Admin Dashboard |
| De controle achter elk incident, elke waarschuwing en elke statuswijziging van een monitor, zoals **Logboeken bekijken** die toont | Volledig gedurende 90 dagen, tenzij gewijzigd, 90 dagen op OneUptime Cloud; daarna alleen de samenvatting: statuscode, responstijd en de criteria waaraan ze voldeed | Op een zelfgehoste installatie, **Volledige controles** in het Admin Dashboard |
| De codetaken, onderzoeken van incidenten en waarschuwingen en chats van OneUptime AI, met elke stap die AI heeft gezet | 90 dagen, tenzij gewijzigd, 90 dagen op OneUptime Cloud, gerekend vanaf het laatste bericht van een taak of chat; wat nog loopt, blijft bewaard, net als een taak waarvan het pullverzoek open is of waarvan de samengevoegde fix nog in productie wordt gecontroleerd | Op een zelfgehoste installatie, **Taken, onderzoeken en chats** in het Admin Dashboard |
| De statuswijzigingen van elke monitor, met de controle achter elke wijziging, en zijn feed | Alle, tenzij gewijzigd; op OneUptime Cloud feeditems 3 jaar | Op een zelfgehoste installatie, **Statuswijzigingen** in het Admin Dashboard |

### Statusgeschiedenis van monitoren

Looptijd, statuspagina's en SLO's worden berekend uit de statuswijzigingen van elke monitor, dus ze worden allemaal bewaard tot een beheerder een duur kiest onder **Statusgeschiedenis van monitoren** in het Admin Dashboard: 400 dagen, of 2, 3 of 5 jaar. Daarna, elke dag:

- Elke statuswijziging die langer geleden eindigde, wordt verwijderd met de controle erachter, en zo ook elk ouder item in de feed van een monitor.
- De huidige status van een monitor, en elke wijziging die een deel van de laatste 90 dagen beslaat, blijven altijd bestaan, zodat statuspagina's, monitoroverzichten en monitorgroepen nooit een dag verliezen die ze tonen.
- Elke duur is langer dan de 366 dagen die een SLO terug kan kijken, dus een SLO meet hetzelfde.
- Looptijd over een periode die begint vóór de oudste bewaarde wijziging telt alleen de tijd die de bewaarde wijzigingen beslaan, en de statustijdlijn van een monitor begint bij die wijziging.

## Wat bewaring kost

- **Op OneUptime Cloud** wordt telemetrie gefactureerd per opgenomen GB, en de prijs per GB omvat 15 dagen bewaring. Langere bewaring kost naar verhouding meer: 30 dagen kost per GB twee keer zoveel als 15. Kortere bewaring kost naar verhouding minder, maar bewaring korter dan 7 dagen wordt gefactureerd als 7 dagen. Elk record wordt gefactureerd voor de dagen dat het wordt bewaard: een soort telemetrie, een logboekernst, een spanstatus of een service die u langer bewaart, kost meer dan de rest, en wat u korter bewaart, kost minder. Een uitzondering kost niet meer als ze langer wordt bewaard met de logboekregel of span waar ze vandaan komt. Een overschrijving die een proefperiode of een hoger abonnement liet staan, telt ook mee, totdat u [haar verwijdert](#als-het-abonnement-of-de-licentie-geen-overschrijvingen-meer-omvat). **Projectinstellingen → Telemetrie & APM → Gebruik** toont per dag hoeveel elke service stuurde en hoe lang dat wordt bewaard.
- **Bij zelf hosten** staat telemetrie in ClickHouse, en bewaring vermenigvuldigt de schijfruimte ervan. Zie [Sizing](/docs/installation/sizing#de-bewaartermijn-en-het-effect-op-opslag).

Telemetrie die u niet nodig hebt, kost niets als ze nooit wordt opgeslagen: [Drop-filters en scrub-regels](/docs/telemetry/drop-filters-and-scrub-rules) gooien haar weg zodra ze binnenkomt.

## Problemen oplossen

:::details Ik heb de bewaring verlaagd, maar oude gegevens staan er nog
Een record houdt de vervaldatum waarmee het bij aankomst is voorzien. Records die vóór de wijziging zijn opgeslagen, worden op hun eigen datum verwijderd, en alleen nieuwe records volgen de nieuwe bewaring.
:::

:::details De overschrijvingskaarten tonen een upgradeverzoek
Bewaringsoverschrijvingen vragen de Enterprise Edition op een zelfgehoste installatie, en het Scale-abonnement op OneUptime Cloud. Tot dan wordt alles bewaard volgens de standaard van het project.
:::

:::details Schijfruimte komt een dag nadat gegevens verlopen terug
Verlopen records verschijnen niet meer in zoekopdrachten, grafieken en lijsten zodra ze verlopen. Op schijf worden logboeken, metrieken, traces, uitzonderingen en profielen bij de eerste middernacht daarna verwijderd, dus hun ruimte komt tot een dag later terug.
:::

## Volgende stappen

:::cards
- [Ingestiesleutels](/docs/telemetry/ingestion-keys): Stuur telemetrie naar uw project.
- [Drop-filters en scrub-regels](/docs/telemetry/drop-filters-and-scrub-rules): Houd alleen de telemetrie die u nodig hebt.
- [Services](/docs/telemetry/services): Stel de eigen bewaring van een service in.
- [Enterprise Edition](/docs/self-hosted/enterprise): Wat bewaringsoverschrijvingen meebrengen.
:::
