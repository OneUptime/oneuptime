# Noodherstel

Wat u verliest met een schijf, een volume of een hele server, hoeveel gegevens elke manier om een back-up te maken kan verliezen, hoe lang terugzetten duurt, en hoe u controleert dat uw back-ups terug te zetten zijn voordat u ze nodig hebt. De opdrachten zijn die van OneUptime 18.4, zijn scripts en zijn Helm-chart.

:::cards
- [Wat elk volume bevat](#wat-elk-volume-bevat): Wat het verliezen ervan kost, hoe u herstelt en of OneUptime het u laat weten.
- [Hoeveel een back-up kan verliezen](#hoeveel-een-back-up-kan-verliezen): Het herstelpunt en een indicatieve hersteltijd van elke manier om een back-up te maken.
- [Terugzetten oefenen](#terugzetten-oefenen): Zet een back-up terug waar hij niets vervangt, controleer hem en meet hoe lang het duurt.
- [Bewaar dit buiten de server](#bewaar-dit-buiten-de-server): De back-ups, de sleutels en de licentie.
- [Wanneer u VALKEY_APPEND_ONLY aanzet](#wanneer-u-valkey_append_only-aanzet): Zelden, en alleen waar een Valkey draait. Een herstart ervan verliest geen werk in de wachtrij.
:::

## Wat elk volume bevat

OneUptime bewaart zijn gegevens in twee datastores. PostgreSQL bevat alles wat u hebt ingesteld: verliest u het zonder back-up, dan begint u weer bij nul. ClickHouse bevat de telemetrie, waar OneUptime zonder kan draaien. Waar ook een Valkey draait, zoals op Kubernetes, bevat die caches, tellers en locks, die OneUptime opnieuw aanmaakt.

### Volumes bij Docker Compose

Docker Compose bewaart elke datastore in een Docker-volume dat naar het project is genoemd: `oneuptime_` en de naam van het volume, tenzij u `COMPOSE_PROJECT_NAME` hebt gewijzigd. `docker volume ls` somt ze op.

| Volume | Wat het bevat | Wat het verliezen ervan kost | Hoe u herstelt | Laat OneUptime het u weten? |
| --- | --- | --- | --- | --- |
| `oneuptime_postgres` | Alles wat u hebt ingesteld: projecten, monitoren, incidenten, bereikbaarheidsbeleid, statuspagina's, gebruikers, geüploade bestanden en de eigen instellingen van de server. | Alles. OneUptime begint opnieuw als een nieuwe server, zonder accounts. | Zet de laatste back-up terug met `npm run restore` (zie [Back-up en herstel](/docs/installation/docker-compose#back-up-en-herstel)), of die van de Enterprise Edition (zie [Een back-up terugzetten](/docs/installation/backups#een-back-up-terugzetten)). | Nee: het toont zijn registratiepagina, zoals een nieuwe server doet. Zolang PostgreSQL niet antwoordt, noemt **OneUptime-gezondheid** **PostgreSQL** (`postgres`). |
| `oneuptime_postgres-17` | De gegevens van PostgreSQL 17, zodra `npm run upgrade-postgres` alles wat `oneuptime_postgres` bevatte daarheen heeft verplaatst: `config.env` zegt dan `POSTGRES_VOLUME=postgres-17`. | Alles, zoals het verliezen van `oneuptime_postgres` vóór de overstap zou kosten. Totdat u `oneuptime_postgres` verwijdert, bewaart dat volume de gegevens van vóór de overstap, zonder wat er sindsdien is geschreven. | Zet de laatste back-up terug met `npm run restore`, zoals bij `oneuptime_postgres`. | Nee, zoals bij `oneuptime_postgres`. |
| `oneuptime_clickhouse` | Logs, metrics, traces, exceptions en monitorlogs, en wat ClickHouse Keeper over de tabellen bijhoudt, dat ClickHouse nodig heeft om ernaar te schrijven. | De telemetriegeschiedenis. OneUptime maakt lege tabellen aan wanneer het start, en bewaart vanaf dan nieuwe telemetrie. | Zet een ClickHouse-back-up terug (zie [ClickHouse op de nieuwe server terugzetten](/docs/installation/move#clickhouse-op-de-nieuwe-server-terugzetten)), of begin met lege tabellen. | Nee. Zolang ClickHouse niet antwoordt: **ClickHouse** (`clickhouse`). Wanneer de schijf ervan volloopt: **ClickHouse-schijf** (`clickhouse-disk`). |
| `oneuptime_valkey` | Niets, behalve als er een Valkey draait, met `ha` in `COMPOSE_PROFILES`, en `VALKEY_APPEND_ONLY=yes`: dan de cache van OneUptime. | Hooguit tellers zoals die van de snelheidslimieten: de taken die wachten op uitvoering, en al het andere dat niet verloren mag gaan, staan in PostgreSQL. | Niets om te herstellen. OneUptime vult zijn cache opnieuw. | Nee. Zolang Valkey niet antwoordt: **Valkey** (`valkey`). Wanneer het niet naar het volume kan schrijven: **Valkey-persistentie** (`valkey-persistence-failed`). |
| `oneuptime_clamav` | De malwarehandtekeningen van ClamAV, wanneer `COMPOSE_PROFILES=clamav` het draait. | Een nieuwe download van de handtekeningen. Uploads worden geweigerd totdat ClamAV antwoordt. | Niets om terug te zetten: ClamAV downloadt ze wanneer het start. | Nee. |
| `oneuptime_sip-voice-gateway-voices` | De Piper-stemmen die erin zijn gezet voor de SIP Voice Gateway, wanneer `COMPOSE_PROFILES=sip-voice-gateway` het draait. | Die stemmen. De gateway spreekt zijn oproepen uit met eSpeak-NG, dat in zijn image zit, totdat ze er weer in staan. | Zet de Piper-bestanden `.onnx` en hun `.onnx.json`-bestanden er weer in (zie [Air-gapped SMS en oproepen](/docs/self-hosted/air-gapped-sms-and-calls)). | Nee. |
| `oneuptime_telemetry-wal` | De logs, metrics en traces die de app heeft aangenomen en nog niet naar ClickHouse heeft geschreven, die van elke app-container in een eigen map. Het volume is leeg, behalve zolang ClickHouse onbereikbaar of bezet is. | Die telemetrie, hoewel de afzenders te horen kregen dat ze was ontvangen. Zolang ClickHouse antwoordt, niets: de app schrijft wat hij aanneemt binnen enkele seconden naar ClickHouse. | Niets om terug te zetten: Docker maakt het volume opnieuw aan bij de volgende `npm start`. Een container die start, schrijft naar ClickHouse wat de gestopte containers erin hebben achtergelaten. | Nee. Zolang ClickHouse niet antwoordt: **ClickHouse** (`clickhouse`). |
| `oneuptime_browser-runner-key` | De sleutel waaraan `probe-1` en `browser-runner` elkaar herkennen, bij elke start opnieuw gemaakt. | Niets. | Niets om terug te zetten. | Nee. |

Zonder Valkey bewaart de `app` in het eigen geheugen wat Valkey zou bewaren. Bij het stoppen schrijft hij dat naar PostgreSQL, dus bij het herstarten of bijwerken van OneUptime gaat er niets verloren. Wordt hij afgebroken of valt zijn server uit, dan wordt iedereen die hij wilde oproepen alsnog opgeroepen: alleen de laatste seconden van een paar tellingen gaan verloren, en wie op dat moment aan het inloggen was, begint opnieuw. Geeft u OneUptime later een Valkey, of zet u die weer uit, dan verhuist wat geteld is mee, en wat niet verloren mag gaan, blijft in PostgreSQL.

Twee dingen in de map `oneuptime` zijn net zo belangrijk:

- **`config.env`** bevat `ENCRYPTION_SECRET` en de andere sleutels, tenzij OneUptime er een uit een bestand leest, zoals het bestand dat `ENCRYPTION_SECRET_FILE` noemt: dat bestand is net zo belangrijk. OneUptime start niet op een database die met een andere `ENCRYPTION_SECRET` is versleuteld, en zijn log en `npm run doctor` zeggen waarom. Op een database van vóór de tijd dat OneUptime zijn sleutel controleerde, start het wel, maar lezen de inloggegevens die het opslaat als leeg, mislukken aanmeldingen met een wachtwoord en noemt **OneUptime-gezondheid** **Versleutelingsgeheim** (`encryption-secret-mismatch`). Zie [Geheimen](/docs/self-hosted/secrets).
- **`Backups`** bevat de back-ups die `npm run backup` maakt. Een schijf die het begeeft, neemt ze mee, tenzij ze van de server af zijn gekopieerd.

### Volumes bij Kubernetes

De chart bewaart elke datastore op een PersistentVolumeClaim, waarbij `<release>` de naam van uw release is. `kubectl get pvc -n <namespace>` somt ze op.

| Volume | Wat het bevat | Wat het verliezen ervan kost | Hoe u herstelt | Laat OneUptime het u weten? |
| --- | --- | --- | --- | --- |
| `data-<release>-postgresql-0` | De ingebouwde PostgreSQL: alles wat u hebt ingesteld, zoals bij Docker Compose. | Alles. OneUptime begint opnieuw als een nieuwe server, zonder accounts. | Zet de laatste back-up terug: de snapshot van het volume die uw cloud maakte, een dump (zie [De ingebouwde PostgreSQL terugzetten vanuit een dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump)), of de back-up van de Enterprise Edition (zie [Een back-up terugzetten](/docs/installation/backups#een-back-up-terugzetten)). | Nee, zoals bij Docker Compose. Zolang PostgreSQL niet antwoordt: **PostgreSQL** (`postgres`). |
| `data-<release>-clickhouse-shard0-0` | De ingebouwde ClickHouse: de telemetrie, en wat zijn Keeper over de tabellen bijhoudt. | De telemetriegeschiedenis. | Zet een ClickHouse-back-up terug: die van de Enterprise Edition, of die van ClickHouse zelf (zie [ClickHouse op Kubernetes terugzetten](/docs/installation/move#clickhouse-op-kubernetes-terugzetten)). Of begin met lege tabellen, die de migratie-Job bij de volgende `helm upgrade` aanmaakt. | Nee. Zolang ClickHouse niet antwoordt: **ClickHouse** (`clickhouse`). Wanneer de schijf ervan volloopt: **ClickHouse-schijf** (`clickhouse-disk`). |
| `data-<release>-valkey-0` | Alleen met `valkey.master.persistence.enabled`: de cache van OneUptime. | Hooguit tellers zoals die van de snelheidslimieten: de taken die wachten op uitvoering, en al het andere dat niet verloren mag gaan, staan in PostgreSQL. | Niets om terug te zetten. | Nee. Zolang het niet antwoordt: **Valkey** (`valkey`). |
| `<release>-postgresql-cnpg-1`, `-2`, `-3` | Met CloudNativePG: één kopie van PostgreSQL per instantie. | Eén: niets, want de andere bevatten dezelfde gegevens. Het volume van de primary verliezen kan de laatste schrijfacties kosten die de standby's nog niet hadden ontvangen. Allemaal: alles. | Eén: CloudNativePG bouwt de instantie opnieuw op uit de andere. Allemaal: zet een volumesnapshot terug (zie [Het CloudNativePG-cluster terugzetten vanuit een volumesnapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot)). | Nee. Zolang PostgreSQL niet antwoordt: **PostgreSQL** (`postgres`). |
| `data-volume-template-chi-…`, één per ClickHouse-replica | Met de Altinity-operator: één kopie van de telemetrie per replica. | Eén: niets, zolang de andere replica dezelfde gegevens bevat. Allemaal: de telemetriegeschiedenis. | Eén: controleer, zodra de replica op een nieuw volume draait, op **OneUptime-gezondheid > ClickHouse** of hij is bijgewerkt. Allemaal: zoals bij de ingebouwde ClickHouse. | **OneUptime-gezondheid > ClickHouse** noemt een replica die achterloopt of ontbreekt (Enterprise Edition). |
| `data-<release>-clickhouse-keeper-0`, `-1`, `-2` | Met de Altinity-operator: ClickHouse Keeper, dat bijhoudt wat de gerepliceerde tabellen bevatten. | Eén: niets, want de andere twee zijn het nog met elkaar eens. Meer dan één: de tabellen van ClickHouse kunnen alleen-lezen worden, en nieuwe telemetrie wordt niet opgeslagen. | Eén: de nieuwe haalt de andere twee in. Meer dan één: voer, zodra Keeper draait, [`SYSTEM RESTORE REPLICA`](https://clickhouse.com/docs/sql-reference/statements/system#restore-replica) uit op elke tabel die alleen-lezen is. | **OneUptime-gezondheid > ClickHouse** toont de replica's die alleen-lezen zijn en de verbinding met Keeper (Enterprise Edition). |

De sleutels staan niet op een volume: de chart bewaart ze in het Secret `<release>-secrets`, tenzij u ze in uw waarden instelt. `helm uninstall` laat dat Secret en de volumes staan, en de namespace verwijderen verwijdert beide. Bewaar een kopie van de sleutels buiten het cluster: zie [Uw sleutels bewaren](/docs/installation/kubernetes#uw-sleutels-bewaren).

De telemetrie die de pods van de app en van de ingest hebben aangenomen en nog niet naar ClickHouse hebben geschreven, staat ook niet op een volume: de pods van een Deployment houden geen schijf. Stopt een pod terwijl ClickHouse onbereikbaar is, dan draagt hij die rijen over aan een andere pod van zijn Deployment, die ze in zijn eigen write-ahead log bewaart en naar ClickHouse schrijft zodra dat kan. Een pod die stopt terwijl er geen andere draait, of die wordt gestopt voordat hij klaar is, verliest ze.

## Hoeveel een back-up kan verliezen

Terugzetten brengt het moment terug waarop de back-up werd gemaakt, en verliest wat daarna is geschreven: de tijd tussen twee back-ups is hoeveel u kunt verliezen, uw herstelpunt. Hoe lang terugzetten duurt, uw hersteltijd, hangt af van de grootte van de gegevens en van uw schijven.

| Hoe u een back-up maakt | Herstelpunt: wat terugzetten kan verliezen | Hersteltijd, indicatief |
| --- | --- | --- |
| `npm run backup`, elke nacht (Docker Compose) | Tot een dag: het draait om 03:00, de tijd van deze server (`BACKUP_AT`). Alleen PostgreSQL, tenzij u ook een back-up van ClickHouse maakt. Gaat de server verloren, dan blijven alleen de back-ups over die ervan af zijn gekopieerd. | Het terugkopiëren, het terugzetten van PostgreSQL (hieronder), en een paar minuten om OneUptime te stoppen en weer te starten. |
| De back-ups van de Enterprise Edition | Tot de tijd tussen twee back-ups, van een uur tot een week (**Hoe vaak**), en de tijd die een back-up duurt. | Het downloaden van de back-up uit uw opslag, het terugzetten van PostgreSQL (hieronder), en het terugzetten van ClickHouse, dat zijn back-up terugkopieert. |
| De volumesnapshots van CloudNativePG (Kubernetes) | Tot de tijd tussen twee snapshots: een dag met het schema in [Een back-up van uw gegevens maken](/docs/installation/kubernetes#een-back-up-van-uw-gegevens-maken). Alleen PostgreSQL. | Meestal minuten, ongeacht de grootte: het volume van het nieuwe cluster wordt van de snapshot gemaakt. |
| De snapshots die uw cloud van de volumes maakt | Tot de tijd tussen twee snapshots. | Meestal minuten, ongeacht de grootte: elk volume wordt van zijn snapshot gemaakt. |
| Een dump van de ingebouwde PostgreSQL van de chart, met de hand gemaakt | Alles sinds u de laatste maakte. | Het terugkopiëren, het terugzetten van PostgreSQL (hieronder), en de tijd om OneUptime te stoppen en weer te starten. |

Ter vergelijking, met `pg_restore` in één job, zoals `npm run restore` het draait, op een drukke cloudserver met SSD-opslag en PostgreSQL 15: de 1.200 tabellen van OneUptime en hun 4.900 indexen, zonder rijen, duurden anderhalve minuut, en een tabel van 2,5 GB met drie indexen, een dump van 370 MB, duurde één minuut. Reken dus op een paar minuten, en ongeveer een halve minuut extra per GB database. Tabellen met veel indexen, en tragere schijven, duren langer. Bij sommige clouds leest een volume dat van een snapshot is gemaakt eerst traag, totdat de gegevens ervan uit de snapshot zijn opgehaald. Uw eigen cijfers komen uit een oefening: zie [Terugzetten oefenen](#terugzetten-oefenen).

### Geen herstel naar een willekeurig tijdstip

Geen enkele editie van OneUptime kan terugzetten naar een willekeurig tijdstip (point-in-time recovery). Elke manier hierboven brengt het moment terug waarop de back-up of snapshot werd gemaakt, nooit een moment ertussen. Om PostgreSQL naar een willekeurig moment terug te zetten, moet de write-ahead log ervan worden gearchiveerd terwijl die wordt geschreven, en dat stelt OneUptime niet in:

- **Een eigen PostgreSQL**, met [pgBackRest](https://pgbackrest.org) of [WAL-G](https://github.com/wal-g/wal-g) die de write-ahead log archiveert naar opslag buiten de server.
- **Een beheerde PostgreSQL**, zoals Amazon RDS, Google Cloud SQL of Azure Database for PostgreSQL, die herstel naar een willekeurig tijdstip zo veel dagen mogelijk houdt als u kiest. Zie [Naar een beheerde PostgreSQL](/docs/installation/move#naar-een-beheerde-postgresql).
- **CloudNativePG met de [Barman Cloud-plugin](https://cloudnative-pg.io/plugin-barman-cloud/)**, die de write-ahead log naar objectopslag archiveert. De chart stelt die niet in.

Ook ClickHouse kent geen herstel naar een willekeurig tijdstip: een ClickHouse-back-up is het moment waarop hij werd gemaakt.

### PostgreSQL en ClickHouse krijgen op verschillende momenten een back-up

`npm run backup` en de Enterprise Edition maken eerst een back-up van PostgreSQL, daarna van ClickHouse. De PostgreSQL-back-up is het moment waarop de dump begon. De ClickHouse-back-up begint zodra de dump klaar is, en bevat elke tabel zoals die was toen ClickHouse haar las. ClickHouse bevat dus iets meer: de telemetrie en monitorlogs van de minuten die de dump duurde, een halve minuut voor de tabel van 2,5 GB hierboven. Snapshots van twee volumes liggen zo ver uit elkaar als de momenten waarop ze werden gemaakt, tenzij uw opslag ze samen maakt. Docker Compose houdt beide volumes meestal op één schijf, en een snapshot van die schijf legt beide op één moment vast.

Samen teruggezet werken de twee nog steeds samen: de telemetrie van die minuten kan monitoren, incidenten of services noemen die de teruggezette PostgreSQL niet heeft. Zet u alleen PostgreSQL terug, dan houdt ClickHouse de telemetrie die sinds de back-up is geschreven, voor monitoren en services die misschien niet meer bestaan.

## Terugzetten oefenen

Zolang een back-up niet is teruggezet, weet u niet of dat lukt. Zet er een terug waar hij niets vervangt, controleer wat hij bevat en meet hoe lang het duurt: die tijd is het grootste deel van uw hersteltijd. Doe het zodra uw back-ups draaien, na elke upgrade naar een nieuwe hoofdversie, en om de paar maanden.

### Oefenen bij Docker Compose

`npm run restore` zet terug in een database met een andere naam, terwijl OneUptime op zijn eigen database blijft draaien. Voer het uit zonder `--with-clickhouse`, dat de tabellen van ClickHouse zou vervangen. Tussen oefeningen door zet `npm run backup -- --verify`, of `BACKUP_VERIFY=weekly` in `config.env`, de dump terug in een tijdelijke PostgreSQL en zegt het of die terug te zetten is: zie [Controleer of een back-up kan worden teruggezet](/docs/installation/docker-compose#controleer-of-een-back-up-kan-worden-teruggezet).

:::steps
#### Het terugzetten op een tijdelijke database richten

Stel in `config.env` `DATABASE_RESTORE_NAME` in op een database die niet bestaat:

```bash title="config.env"
DATABASE_RESTORE_NAME=oneuptimedb_rehearsal
```

#### De nieuwste back-up erin terugzetten

```bash
time npm run restore
```

Controleer, voordat het om bevestiging vraagt, dat het `oneuptimedb_rehearsal` als doeldatabase noemt. Het controleert of `ENCRYPTION_SECRET` in `config.env` de sleutel is waarmee de back-up is gemaakt (met `ENCRYPTION_SECRET_FILE` ingesteld kan het dat niet, en zegt het dat), zet de back-up terug in `oneuptimedb_rehearsal` en laat OneUptime draaien. Om de kopie te oefenen die de server heeft verlaten, zet u die eerst in de map `Backups` en noemt u hem: `npm run restore -- db-<date>T<time>Z-v<version>.backup`.

#### Controleren wat de tijdelijke database bevat

```bash
echo 'SELECT (SELECT count(*) FROM "User") AS users, (SELECT count(*) FROM "Project") AS projects, (SELECT count(*) FROM "Monitor") AS monitors' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d oneuptimedb_rehearsal'
```

De aantallen zijn die van de dag waarop de back-up werd gemaakt.

#### De tijdelijke database verwijderen

```bash
echo 'DROP DATABASE "oneuptimedb_rehearsal"' | sh Scripts/Install/WithConfig.sh sh -c 'docker compose exec -T postgres psql -U "$DATABASE_USERNAME" -d postgres'
```

Zet daarna `DATABASE_RESTORE_NAME` in `config.env` terug op `oneuptimedb`, of op uw `DATABASE_NAME` als u die hebt gewijzigd.
:::

Oefen één keer per jaar het verlies van de hele server: volg op een andere server [Van Docker Compose naar Docker Compose](/docs/installation/move#van-docker-compose-naar-docker-compose) met alleen wat u buiten de server bewaart.

### Terugzetten oefenen met de back-ups van de Enterprise Edition

Oefen op een staging-installatie, nooit op productie: terugzetten vervangt de gegevens van de installatie waarop het draait. Staging zet de back-up terug vanuit eigen opslag, dus houdt het zijn eigen back-upinstellingen en maakt het nooit back-ups in uw productieopslag. Tussen oefeningen door zet de wekelijkse [hersteloefening](/docs/installation/backups#hersteloefeningen) de nieuwste back-up terug in tijdelijke databases naast de live databases, en Serverinstelling toont wanneer er voor het laatst een slaagde.

:::steps
#### Een back-up naar eigen opslag kopiëren

Kies op productie een back-up, zoals de nieuwste in **Instellingen → Back-ups**, en kopieer de map ervan, `oneuptime/backups/<backup>/` met alles erin, van uw bestemming naar een bucket of container die voor niets anders wordt gebruikt, op hetzelfde pad. De staging-installatie leest en schrijft dan daar, nooit in uw productieback-ups.

#### Een staging-OneUptime installeren

Installeer de Enterprise Edition op een andere server of een ander cluster, op de versie die de back-up heeft gemaakt of een nieuwere, met de `ENCRYPTION_SECRET` van productie (zie [OneUptime verhuizen](/docs/installation/move)). Terugzetten heeft geen licentie nodig, dus een nieuwe installatie in haar proefperiode kan terugzetten.

#### De back-up op staging terugzetten

Stel op staging in **Instellingen → Back-ups** de eigen bucket in als bestemming. De back-up staat daar in de lijst: zet hem terug zoals [Een back-up terugzetten](/docs/installation/backups#een-back-up-terugzetten) zegt, en noteer hoe lang het duurt.

#### Staging controleren en daarna verwijderen

Meld u aan met een account van productie, zoek uw monitoren en open **OneUptime-gezondheid**: het noemt geen bevinding **Versleutelingsgeheim**. Het terugzetten hield de eigen back-upinstellingen van staging, dus staging maakte nooit back-ups in uw productieopslag. Deïnstalleer staging en verwijder de bucket ervan.
:::

### Oefenen bij Kubernetes

- **De ingebouwde PostgreSQL:** zet een dump terug in een nieuwe database naast die van OneUptime, dat blijft draaien: voer stap 2 en 3 uit van [De ingebouwde PostgreSQL terugzetten vanuit een dump](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-built-in-postgresql-from-a-dump), controleer de rijen en verwijder daarna de nieuwe database.
- **CloudNativePG:** zet een volumesnapshot terug in een eigen cluster, naast dat van OneUptime: voer stap 1 en 2 uit van [Het CloudNativePG-cluster terugzetten vanuit een volumesnapshot](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Postgres.md#restore-the-cloudnativepg-cluster-from-a-volume-snapshot), vergelijk de gegevens ervan met die van OneUptime en verwijder daarna dat cluster: `kubectl delete cluster <release>-postgresql-check -n <namespace>`.

## Bewaar dit buiten de server

Een kopie op de eigen schijf van de server gaat met die schijf verloren. Bewaar deze dingen ergens anders, zoals in een andere regio of een ander cloudaccount:

- **De back-ups.** Bij Docker Compose kopieert `BACKUP_OFFSITE_DESTINATION` elke back-up van de server af: zie [Kopieer de back-ups van de server af](/docs/installation/docker-compose#kopieer-de-back-ups-van-de-server-af). De Enterprise Edition schrijft zijn back-ups naar opslag die u kiest: kies opslag die niet op dezelfde server of in hetzelfde cluster staat. Bewaar de snapshots van uw cloud in een andere regio of een ander account, waar uw cloud dat toestaat.
- **De sleutels.** Bij Docker Compose `config.env`: `BACKUP_OFFSITE_INCLUDE_CONFIG=true` kopieert het naast elke back-up, versleuteld met een wachtwoordzin die u ergens anders bewaart, zoals in een wachtwoordmanager. Een sleutel die OneUptime uit een bestand leest (zie [Geheimen uit bestanden lezen](/docs/self-hosted/hardening#geheimen-uit-bestanden-lezen)), zit niet in die kopie: bewaar ook het bestand. Bij Kubernetes uw waarden en het Secret `<release>-secrets`: zie [De waarden en sleutels kopiëren](/docs/installation/move#de-waarden-en-sleutels-kopiëren). Zonder `ENCRYPTION_SECRET` start OneUptime niet op een teruggezette database.
- **De bestemming van de back-ups.** Bij de Enterprise Edition de bucket, de regio of het endpoint ervan, en een sleutel die hem mag lezen. OneUptime bewaart die in de database die de back-ups terugzetten, dus een nieuwe installatie heeft ze van ergens anders nodig om de back-ups te vinden.
- **De licentie.** Bewaar uw licentiesleutel: een teruggezette database brengt zijn licentie mee terug, en een nieuwe, lege database heeft de sleutel nodig om te activeren. Een offline licentietoken werkt alleen op de installatie waarvoor het is uitgegeven. Zie [Licenties](/docs/self-hosted/enterprise#licenties).

### De offline Enterprise-licentie blijven gebruiken bij noodherstel

De `instanceId` van een Enterprise-installatie staat in PostgreSQL (`GlobalConfig`), en elk ondertekend offline licentietoken is aan die `instanceId` gebonden:

- Koud herstel (back-up of snapshot van PostgreSQL): zet u PostgreSQL terug op een vervangende server of een vervangend cluster, dan komt de oorspronkelijke `instanceId` mee terug. Het offline licentietoken van productie blijft direct na het terugzetten geldig, of het nu in PostgreSQL is teruggezet of via `enterpriseLicense.offlineToken.existingSecret` / `ENTERPRISE_LICENSE_TOKEN_FILE` is gekoppeld.
- Warme standby (een aparte, lege PostgreSQL-database): een standby die vanaf nul is ingericht, genereert een andere `instanceId`. Geef een warme standby een eigen offline token als hij al vóór de failover draait, of laat hem naar een gerepliceerde of teruggezette kopie van de PostgreSQL van productie wijzen, zodat hij bij de promotie de `instanceId` van productie overneemt.
- Zie [Declaratieve offline licenties met GitOps](/docs/self-hosted/enterprise#declaratieve-offline-licenties-met-gitops) voor het roteren van het Kubernetes-Secret en voor tokens buiten productie.

## Wanneer u VALKEY_APPEND_ONLY aanzet

Zelden, en alleen waar een Valkey draait: op Kubernetes, of op Docker Compose met `ha` in `COMPOSE_PROFILES`. Zonder een Valkey doet de instelling niets. Valkey bevat de cache van OneUptime, en kortlevende tellers en locks. Zoals het wordt geleverd bewaart het niets op schijf, dus een herstart, door een herstart van de server, een update van de image of een crash, maakt het leeg, en OneUptime vult het gaandeweg weer. De taken die wachten op uitvoering staan in PostgreSQL, dus er gaat er geen verloren.

Zet het aan om de tellers, zoals die van de snelheidslimieten, na een herstart te behouden. Stel het met Docker Compose in `config.env` in en voer daarna `npm start` uit:

```bash title="config.env"
VALKEY_APPEND_ONLY=yes
```

Valkey schrijft dan een append-only-bestand naar zijn volume, hooguit een seconde achter, dat schijfruimte inneemt tot ongeveer `VALKEY_MAX_MEMORY`, en geheugen voor de kopie die het maakt wanneer het het bestand herschrijft. Op Kubernetes doet `valkey.master.persistence.enabled: true` hetzelfde.

Wanneer Valkey zijn bestand niet kan schrijven, noemt **OneUptime-gezondheid** **Valkey-persistentie** (`valkey-persistence-failed`).

## Volgende stappen

:::cards
- [Back-up en herstel](/docs/installation/docker-compose#back-up-en-herstel): `npm run backup` en `npm run restore` bij Docker Compose.
- [Back-ups](/docs/installation/backups): De back-ups van de Enterprise Edition, volgens een schema, naar opslag die van u is.
- [OneUptime verhuizen](/docs/installation/move): Een installatie terugzetten op een nieuwe server of een nieuw cluster.
:::
