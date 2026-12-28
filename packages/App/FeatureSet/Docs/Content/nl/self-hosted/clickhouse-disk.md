# ClickHouse-schijf

ClickHouse bewaart alle telemetrie van een server: de logs, metrics, traces, exceptions en profielen. Wanneer een van zijn schijven volloopt, slaat ClickHouse geen telemetrie meer op. OneUptime controleert elke ClickHouse-schijf elke vijf minuten, en waarschuwt de hoofdbeheerders voordat er een volloopt.

:::cards
- [Wat u te horen krijgt](#wat-u-te-horen-krijgt): Een e-mail, daarna een storingsmelding.
- [Wanneer de schijf volloopt](#wanneer-de-schijf-volloopt): De voorspelling, en de laatste 30 dagen van elke schijf.
- [De melding wijzigen of uitzetten](#de-melding-wijzigen-of-uitzetten): Eén schakelaar op de ClickHouse-pagina.
- [ClickHouse meer ruimte geven](#clickhouse-meer-ruimte-geven): Een grotere schijf, of minder telemetrie.
- [Automatisch opschonen](#automatisch-opschonen): De oudste telemetrie verwijderen om ruimte te maken.
- [Ze instellen vanuit uw configuratie](#ze-instellen-vanuit-uw-configuratie): Helm-waarden of `config.env`, voor een nieuwe server.
- [Wanneer ClickHouse telemetrie weigert](#wanneer-clickhouse-telemetrie-weigert): Alleen-lezen tabellen, en Keeper.
- [Telemetrie voorbij de bewaartermijn](#telemetrie-voorbij-de-bewaartermijn): Wat ClickHouse had moeten verwijderen, en hoe u die ruimte vrijmaakt.
:::

## Wat u te horen krijgt

De volste schijf telt: op een cluster is dat de volste schijf van welke shard of replica ook. Dat geldt ook voor een schijf die naar verwachting binnen 14 dagen volloopt, hoe vol hij ook is: zie [Wanneer de schijf volloopt](#wanneer-de-schijf-volloopt).

| Schijf gebruikt | Wat er gebeurt |
| --- | --- |
| 80%, de meldingsdrempel | **OneUptime-gezondheid > Capaciteit** toont **ClickHouse-schijf** als bijna aan de limiet, met de instelling die hem meer ruimte geeft. Elke hoofdbeheerder krijgt een e-mail. |
| Naar verwachting vol binnen 14 dagen | Hetzelfde als bij de drempel. De e-mail zegt wanneer de schijf volloopt. |
| Naar verwachting vol binnen 3 dagen | Elke hoofdbeheerder krijgt de tweede e-mail, gemarkeerd als kritiek. |
| 90% | Elke hoofdbeheerder krijgt de tweede e-mail, gemarkeerd als kritiek, en een storingsmelding per push en sms, via de kanalen die zijn gekozen onder **OneUptime-gezondheid > Storingsmeldingen** in het Admin Dashboard. |
| 5 punten onder de drempel (75%) | Weer gezond. De volgende keer dat de schijf volloopt, krijgt u het opnieuw te horen. |
| Onder 85% na een storingsmelding | Een storingsmelding zegt dat de schijf weer ruimte heeft. |

Elke e-mail gaat één keer uit. De storingsmelding dat de schijf weer ruimte heeft, gaat binnen 5 minuten uit, en elke andere hoogstens één keer per uur.

Dit staat aan op elke server, nieuw of geüpgraded. Een server die is geüpgraded van een release waarin het uit stond, zet het aan: zie [Upgraden](/docs/installation/upgrading#andere-wijzigingen-in-18).

## Wanneer de schijf volloopt

OneUptime voorspelt wanneer elke ClickHouse-schijf volloopt op basis van wat ClickHouse al weet: wat een dag telemetrie op de schijf inneemt, over de laatste zeven volledige dagen, en hoe lang een dag ervan blijft staan voordat de bewaartermijn hem verwijdert. Van een schijf die nog volloopt tot wat de bewaartermijn bewaart, wordt dus niet gezegd dat hij volloopt: telemetrie die 15 dagen wordt bewaard, laat de schijf niet verder groeien zodra de eerste dag ervan is verwijderd. De voorspelling gaat alleen over telemetrie. Wat er verder op de schijf groeit, zoals PostgreSQL, images en back-ups bij Docker Compose, telt mee in hoe vol de schijf is, en dus in de e-mails bij 80% en 90%.

- **OneUptime-gezondheid > Capaciteit** en **OneUptime-gezondheid > ClickHouse** tonen de laatste 30 dagen van elke schijf, en zeggen wanneer hij volloopt, zoals "Bij 40 GB per dag is de schijf over ongeveer 5 dagen vol", of waar de telemetrie erop niet meer groeit, zoals "De telemetrie groeit niet meer zodra de bewaartermijn is bereikt. Van de schijf is dan ongeveer 480 GB van 500 GB in gebruik, als er verder niets op groeit".
- **OneUptime-gezondheid > Capaciteit**, onder **Capaciteitsplan**, zegt of de schijf ruimte heeft voor de helft meer dan waar zijn gegevens stabiliseren, en welke grootte dat wel doet: met de `helm upgrade` die die grootte instelt op Kubernetes, of als de grootte waarnaar u de schijf van de server vergroot op Docker Compose.
- Een schijf die naar verwachting binnen 14 dagen volloopt, is bijna aan de limiet, hoe vol hij ook is: elke hoofdbeheerder krijgt de e-mail, die zegt wanneer hij volloopt, en OneUptime-gezondheid toont een bevinding **ClickHouse-schijf** met de dag. Binnen 3 dagen krijgen ze de tweede e-mail, gemarkeerd als kritiek, en is de bevinding iets om op te lossen. De storingsmelding via push en sms gaat nog steeds uit bij 90% gebruikt.
- Een nieuwe server zegt dat er nog niet genoeg geschiedenis is: de voorspelling heeft drie dagen telemetrie op de schijf nodig.
- Waar de parts van ClickHouse niet kunnen worden gelezen, zoals op een node die niet antwoordt, leest de voorspelling in plaats daarvan de eigen metingen van de schijf: de mediaan van de veranderingen van dag tot dag over de laatste twee weken.
- Van een tabel met telemetrie die ClickHouse had moeten verwijderen, wordt voorspeld dat hij die allemaal houdt, omdat zijn bewaartermijn niet wordt toegepast: zie [Telemetrie voorbij de bewaartermijn](#telemetrie-voorbij-de-bewaartermijn).

OneUptime bewaart elk uur een meting van elke schijf, en van elke andere limiet op de pagina Capaciteit, gedurende 400 dagen. De Workers verwijderen oudere metingen.

Om een schijf die volloopt meer ruimte te geven, verhoogt u bij Kubernetes `clickhouse.persistence.size` (`clickhouseOperator.altinity.persistence.size` met de Altinity-operator) en voert u `helm upgrade` uit. Bij Docker Compose vergroot u de schijf van de server waarop het draait. Of bewaar minder telemetrie: zie [ClickHouse meer ruimte geven](#clickhouse-meer-ruimte-geven).

## De melding wijzigen of uitzetten

:::steps
### De ClickHouse-pagina openen
Open in het Admin Dashboard **OneUptime-gezondheid** en daarna **ClickHouse**.

### Het capaciteitsbeleid bewerken
Kies **Capaciteitsbeleid bewerken**. Zet **Waarschuwen bij hoge capaciteit** uit, of wijzig **Meldingsdrempel (%)**, en sla daarna op.
:::

- Staat het uit, dan wordt er geen e-mail en geen storingsmelding over de schijf van ClickHouse verstuurd. **OneUptime-gezondheid > Capaciteit** toont nog steeds hoe vol hij is.
- Met een drempel boven 90% gaan de tweede e-mail en de storingsmelding in plaats daarvan uit bij de drempel.

## ClickHouse meer ruimte geven

| Installatie | Wat u doet |
| --- | --- |
| Kubernetes (Helm) | Verhoog `clickhouse.persistence.size`, of `clickhouseOperator.altinity.persistence.size` met de Altinity-operator, en voer `helm upgrade` uit. De chart vergroot het volume ter plaatse wanneer de storage class dat toestaat. |
| Docker Compose | Vergroot de schijf van de server waarop Docker Compose draait. ClickHouse bewaart zijn gegevens in het volume `clickhouse`, op die schijf. |
| Alle | Bewaar minder telemetrie: verlaag de bewaartermijn onder **Projectinstellingen > Telemetrie & APM > Gegevensbewaring**. Zie [Gegevensbewaring](/docs/telemetry/data-retention). |

## Automatisch opschonen

Automatisch opschonen staat uit, tenzij u het aanzet op de ClickHouse-pagina.

Staat het aan, dan verwijdert OneUptime definitief de oudste telemetriepartities in het hele cluster zodra een schijf de opschoontrigger bereikt (90% tenzij gewijzigd), totdat elke schijf weer op het opschoondoel zit (80% tenzij gewijzigd). Verwijderde telemetrie kan niet worden teruggehaald, tenzij u een back-up hebt.

Elke keer staat in **OneUptime-gezondheid > Gezondheidslogboek**, met hoeveel van de gebruikte ruimte op de volste schijf telemetrie was. Was het meeste iets anders, zoals bij Docker Compose met PostgreSQL, images en back-ups op dezelfde schijf, dan haalt het opschonen zijn doel misschien nooit: [zet de gegevens van OneUptime op een eigen schijf](/docs/installation/docker-compose#de-gegevens-van-oneuptime-op-een-eigen-schijf-zetten), of verwijder de images van eerdere versies met `npm run cleanup`.

## Ze instellen vanuit uw configuratie

Een server die met Helm of Docker Compose is geïnstalleerd, kan starten met deze instellingen al gemaakt. Stel ze in met de `clickhouseCapacity`-waarden van de Helm-chart, of in `config.env` bij Docker Compose:

```yaml
clickhouseCapacity:
  notifications:
    thresholdPercent: 75
  pruning:
    enabled: true
    thresholdPercent: 90
    targetPercent: 80
```

| Helm-waarde | `config.env` | Wat het aanneemt |
| --- | --- | --- |
| `notifications.enabled` | `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED` | `true` of `false`. Aan, tenzij `false` |
| `notifications.thresholdPercent` | `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT` | Een heel percentage van 1 tot 100. 80 als het niet is ingesteld |
| `pruning.enabled` | `CLICKHOUSE_DATA_PRUNING_ENABLED` | `true` of `false`. Uit, tenzij `true` |
| `pruning.thresholdPercent` | `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT` | Een heel percentage van 1 tot 100. 90 als het niet is ingesteld |
| `pruning.targetPercent` | `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT` | Een heel percentage van 1 tot 100, lager dan de trigger. 80 als het niet is ingesteld |

- Ze worden één keer gelezen, wanneer de server nieuw is. Daarna houdt de ClickHouse-pagina de instellingen bij en toont ze de instellingen die gelden.
- Een waarde die later in de configuratie wordt gewijzigd, wordt niet toegepast. Wijzig hem op de pagina.
- Elke waarde wordt gecontroleerd zoals de pagina hem controleert. Een waarde die zou worden geweigerd, zoals een doel boven de trigger, wordt weggelaten, en het log van de server zegt waarom. De andere worden nog steeds ingesteld.
- Laat een waarde leeg om de standaardwaarde van OneUptime te houden.

## Wanneer ClickHouse telemetrie weigert

Elke ClickHouse-tabel waarin OneUptime telemetrie bewaart, is gerepliceerd, en ClickHouse Keeper coördineert dat, ook op één server. Daar draait Keeper binnen ClickHouse en bewaart het zijn log op de schijf van ClickHouse, dus een volle schijf kan Keeper stoppen. Een tabel waarvan de Keeper-sessie verloren is, wordt alleen-lezen, en ClickHouse weigert elke insert erin terwijl het nog wel antwoordt. Het overzicht van OneUptime-gezondheid, en `npm run doctor`, zeggen dat:

| Bevinding | Wat het betekent |
| --- | --- |
| **Door ClickHouse geweigerde inserts** | In de laatste 10 minuten weigerde ClickHouse telemetrie, en het zegt waarom: `NOT_ENOUGH_SPACE` (een volle schijf), `TABLE_IS_READ_ONLY`, `KEEPER_EXCEPTION` of `NO_ZOOKEEPER` (Keeper), `AUTHENTICATION_FAILED` (het neemt het ClickHouse-wachtwoord van OneUptime niet meer aan). Er staat ook bij of OneUptime die telemetrie bewaart en opslaat zodra ClickHouse die aanneemt, of dat die niet is opgeslagen. |
| **Alleen-lezen ClickHouse-tabellen** | De tabellen die ClickHouse alleen-lezen houdt, op naam. |
| **ClickHouse Keeper** | ClickHouse kan Keeper niet bereiken. |
| **Gedistribueerde inserts van ClickHouse** | Telemetrie die ClickHouse voor zijn shards vasthoudt en niet kon doorsturen, met de tabel. |

Voer de statements hieronder uit in `clickhouse-client`, en lees het log van ClickHouse voor de fout, op uw installatie:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Gebruik de naam van uw release in plaats van `my-oneuptime`. Met de Altinity-operator somt `kubectl get pods` de ClickHouse- en Keeper-pods ervan op.
:::

Zo brengt u alleen-lezen tabellen terug:

:::steps
### ClickHouse ruimte geven
Is een schijf vol, [geef ClickHouse dan eerst meer ruimte](#clickhouse-meer-ruimte-geven).

### Keeper controleren
Op één server is Keeper ClickHouse zelf: lees het log van ClickHouse voor de Keeper-fout. Controleer met de Altinity-operator de `<release>-clickhouse-keeper`-pods.

### De alleen-lezen tabellen opnieuw starten
Som ze op in `clickhouse-client` en start ze daarna een voor een opnieuw:

```sql
SELECT database, table FROM system.replicas WHERE is_readonly;
SYSTEM RESTART REPLICA oneuptime.LogItemV3Local;
```

Zegt ClickHouse dat de metadata van een tabel in Keeper verloren is, voer er dan in plaats daarvan `SYSTEM RESTORE REPLICA` op uit.
:::

Lees voor telemetrie die voor de shards wordt vastgehouden waarom ze niet kon worden doorgestuurd:

```sql
SELECT database, table, error_count, data_files, last_exception FROM system.distribution_queue WHERE data_files > 0;
```

Verhelp wat `last_exception` noemt, zoals een shard die is uitgevallen, een alleen-lezen tabel of een volle schijf. ClickHouse stuurt de bestanden daarna vanzelf; `SYSTEM FLUSH DISTRIBUTED` op de tabel stuurt ze meteen.

## Telemetrie voorbij de bewaartermijn

ClickHouse verwijdert telemetrie voorbij de bewaartermijn in zijn merges op de achtergrond: de rijen van een dag met dezelfde bewaartermijn gaan samen weg, om de eerste middernacht nadat hun bewaartermijn is afgelopen. Merges kunnen niet draaien op een bijna volle schijf, en een mislukte mutatie kan ze ophouden. Dan blijft de telemetrie staan, en loopt de schijf sneller vol dan de bewaarinstellingen toelaten.

OneUptime-gezondheid zegt het wanneer ClickHouse nog telemetrie bewaart die het minstens twee dagen geleden had moeten verwijderen, met de tabellen, hun partities en de grootte. **OneUptime-gezondheid > ClickHouse** toont hoeveel van de schijven van ClickHouse die telemetrie inneemt, met de kopie van elke replica meegeteld, als **Voorbij de bewaartermijn**.

- Een partitie telt alleen wanneer ze helemaal voorbij haar bewaartermijn is, op elke node. Een dag die nog telemetrie binnen haar bewaartermijn bevat, op welke shard ook, telt niet.
- Het wordt gelezen uit de parts van ClickHouse, op elke node. Zolang een node niet antwoordt, toont **Voorbij de bewaartermijn** een streepje: het is dan niet vast te stellen.

Voer de statements hieronder uit in `clickhouse-client`, op uw installatie:

:::tabs
@tab Docker Compose
```bash
sh Scripts/Install/WithConfig.sh docker compose exec clickhouse sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
npm run logs -- clickhouse
```
@tab Kubernetes
```bash
kubectl exec -it my-oneuptime-clickhouse-shard0-0 -c clickhouse -- sh -c 'clickhouse-client --user "$CLICKHOUSE_USER" --password "$CLICKHOUSE_PASSWORD"'
kubectl logs my-oneuptime-clickhouse-shard0-0 -c clickhouse --tail=200
```

Gebruik de naam van uw release in plaats van `my-oneuptime`. Met de Altinity-operator somt `kubectl get pods` de ClickHouse- en Keeper-pods ervan op.
:::

Zo maakt u die ruimte vrij:

:::steps
### ClickHouse laten mergen
Is een schijf bijna vol, [geef ClickHouse dan meer ruimte](#clickhouse-meer-ruimte-geven). Zoek daarna in `clickhouse-client` naar een mutatie die is mislukt, en verhelp of stop die:

```sql
SELECT database, table, mutation_id, latest_fail_reason FROM system.mutations WHERE latest_fail_reason != '';
```

### De bewaartermijn toepassen
Laat ClickHouse de bewaartermijn toepassen op elke partitie die OneUptime-gezondheid noemt, de oudste eerst. Het toont de opdracht voor de oudste, met uw database en cluster, zoals:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' MATERIALIZE TTL IN PARTITION ID '20261112';
```

Dat verwijdert alleen de rijen voorbij hun bewaartermijn. Volg het in `system.mutations` totdat het klaar is:

```sql
SELECT database, table, mutation_id, parts_to_do, latest_fail_reason FROM system.mutations WHERE NOT is_done;
```

### Of de partitie verwijderen
Om de ruimte meteen vrij te maken, verwijdert u in plaats daarvan de partitie, op elke node. `max_partition_size_to_drop = 0` heft de beveiliging van ClickHouse tegen het verwijderen van een partitie boven 50 GB op, alleen voor dit statement:

```sql
ALTER TABLE oneuptime.LogItemV3Local ON CLUSTER 'oneuptime' DROP PARTITION ID '20261112' SETTINGS max_partition_size_to_drop = 0;
```
:::

## Volgende stappen

:::cards
- [Sizing](/docs/installation/sizing): Hoeveel schijfruimte ClickHouse nodig heeft.
- [Gegevensbewaring](/docs/telemetry/data-retention): Hoe lang telemetrie wordt bewaard.
:::
