# Afstamning og pipelines

Afstamning viser, hvilke tabeller hver tabel er bygget af, og hvilke pipelines der skriver til den. Dataobservabilitet samler den fra seks steder på én gang - OpenLineage-hændelser, dbt, synkroniseringer i Fivetran og Airbyte, jobs i dine spor, views og hver databases egen forespørgselshistorik - og bruger den til at knytte hver forsinket eller ødelagt tabel til kørslen bag den, så ét problem åbner én advarsel.

## Hvor afstamningen kommer fra

| Kilde | Hvad den giver |
| --- | --- |
| **OpenLineage** | Hver kørsel af et Airflow-, Dagster-, Spark-, dbt- eller Flink-job og de tabeller, det læste og skrev |
| **dbt** | Hvad hver model er bygget af, hvert build som en kørsel og hver tests resultat |
| **Fivetran og Airbyte** | Hver synkronisering som en kørsel af dens connector og de rå tabeller, den indlæser |
| **Jobs i dine spor** | Et Kubernetes CronJob eller en planlagt funktion, dens kørsler og de tabeller, dens databasekald læste og skrev |
| **Views** | Et view er bygget af de tabeller, det er defineret på (PostgreSQL, Redshift, MySQL 8, SQL Server, Oracle, Snowflake, BigQuery, Athena, views og materialiserede views i ClickHouse, Databricks, MongoDB) |
| **Forespørgselshistorik** | En forespørgsel, der læste én tabel og skrev til en anden (Snowflakes adgangshistorik, BigQuerys jobs, Redshifts forespørgselslog, ClickHouses forespørgselslog, Databricks' afstamningstabel) |

En tabels fane **Afstamning** viser de tabeller, den er bygget af, de pipelines, der skriver til den, med deres seneste kørsel, og de tabeller, der er bygget af den. Hver kant viser, hvor den blev set.

Øverst på fanen tegner et diagram den afstamning nogle trin i hver retning (tre, eller vælg 1, 2 eller 5): til venstre det, tabellen er bygget af, til højre de tabeller og dashboards, der er bygget af den, og de pipelines, der indlæser data udefra, der hvor de kommer ind. Hvert kort viser, hvordan det står til nu - forsinket, en åben advarsel, en mislykket kørsel - og en pil bliver rød, når den seneste kørsel af dens pipeline mislykkedes, så en forsinket tabel kan følges op til den kørsel, der stoppede den. Åbn en hvilken som helst tabel for at centrere diagrammet på den.

Et kort tegner højst ti tabeller i hver retning og tæller resten, for eksempel **+14**. Vælg tallet for at tegne op til ti flere af dem, hvor de er, problemer først, med hver pil mellem dem og det, der allerede er tegnet. **Nulstil diagram** går tilbage til diagrammet, som det først blev tegnet. Når en side rummer så mange tabeller, som et diagram kan, så åbn en tabel for at centrere diagrammet på den.

Hvor kilden nævner kolonner, viser en tabels fane **Kolonner**, hvor hver kolonne kommer fra, og hvad den føder: Snowflakes adgangshistorik (Enterprise-udgaven, som kræver `IMPORTED PRIVILEGES` på databasen `SNOWFLAKE`) og OpenLineages facet `columnLineage`.

Vælg på fanen **Afstamning** en af tabellens kolonner i **Følg en kolonne** for at fremhæve, hvor den kommer fra, og hvor den går hen: op gennem diagrammet til de kolonner, den er bygget af, ned til de kolonner, der er bygget af den, hver navngivet på sin tabel, også hvor kolonnen blev omdøbt undervejs. En pil, hvis kilder ikke nævner kolonner, kan føre den længere end det fremhævede, og diagrammet siger det.

Hver visning af afstamning - fanen **Afstamning** for en tabel, for en pipeline og for en advarsel, **Afstamningskort** og det, OneUptime AI og API'et fortæller - viser kun de tabeller og pipelines, din rolle må læse. En rolle, der er begrænset til det, dens medlemmer ejer, eller til nogle etiketter, ser aldrig en anden tabel eller pipeline: den tegnes ikke, nævnes ikke på nogen pil og tælles ikke med blandt tabellerne længere væk.

## Afstamningskort

**Dataobservabilitet > Afstamningskort** tegner hvert dataflow, dit projekt har set, på én side, så du kan se, hvem der bruger hvilke data, og hvor de løber hen, uden først at vælge en tabel. Det viser:

- **Tjenester**, der skriver til og læser tabeller, ud fra databasespans i dine spor: et span, der navngiver sin tabel (`db.collection.name`, eller det ældre `db.sql.table`) og sin sætning (`db.operation.name`), fx en `INSERT` eller en `SELECT`.
- **Tabeller**, der er bygget af andre tabeller, fra alle kilderne ovenfor.
- **Pipelines**, der indlæser en tabel fra data, OneUptime ikke overvåger, fx en Fivetran-synkronisering. En pipeline, der flytter data mellem to overvågede tabeller, er navngivet på pilen mellem dem.
- **Dashboards** og reverse ETL-synkroniseringer i dine BI-værktøjer, der læser de tabeller, de er bygget på, også når intet andet rører de tabeller. Dashboards og synkroniseringer, der ikke er bygget på nogen tabel, OneUptime overvåger, tegnes med de datasæt, explores, modeller og datakilder, deres BI-værktøj melder; når ingen af et BI-værktøjs dashboards er bygget på en overvåget tabel, siger kortet hvorfor ([Afstamning i Power BI](#afstamning-i-power-bi)).

Hver pil er noget, OneUptime har registreret, aldrig et gæt. Kortene står fra venstre mod højre, som data løber, og viser, hvordan de har det, som på en tabels diagram: rødt for en forsinket tabel, en åben advarsel eller en mislykket kørsel. En pil er blågrøn, hvor en tjenestes spor har set den.

Søg efter en tabel, tjeneste, pipeline eller dashboard for at beholde det, der matcher, og alt opstrøms og nedstrøms for det. Vælg et kort for at fremhæve hele dets afstamning, se, hvad det kommer fra, og hvad det går til, og åbn dets side; **Vis kun dens afstamning** lader kun det blive tilbage på kortet. Kontakterne ved siden af søgningen lader tjenester, pipelines eller dashboards være slået fra. **Liste** viser hver pil som en linje og er det, en telefon åbner med.

Ét kort tegner op til 400 kort, de senest sete flows først; når dit projekt har flere, siger kortet det. Det samme kort leveres af `POST /api/data-observability/lineage/map`, til alle, der må læse dataaktiver, og deres API-nøgler. Et kort med flere siger, hvor mange tabeller det har udeladt, hver talt én gang, og kan begynde et andet sted: vælg en database for at kortlægge flows fra dens tabeller, vælg et BI-værktøj for at kortlægge dets dashboards og kilder, eller skriv et navn, og vælg **Søg i hele projektet** for at kortlægge flows fra alle tabeller, pipelines, tjenester, dashboards, datasæt og datakilder med det i navnet, uanset hvor gamle de er. **Vis hele kortet** går tilbage. Send `{ "dataStoreId": "<database ID>" }`, `{ "dataBiConnectionId": "<BI tool ID>" }` eller `{ "search": "orders" }` for at lade API'ets kort begynde et andet sted.

## OpenLineage

Send OpenLineage-hændelser til OneUptime, uændrede, med en [indtagelsesnøgle](/docs/telemetry/ingestion-keys) til telemetri:

- **URL:** `https://oneuptime.com/telemetry/openlineage` (på en selvhostet OneUptime din egen adresse)
- **Endpoint:** `api/v1/lineage`, OpenLineages standard
- **API-nøgle:** indtagelsesnøglen, sendt som `Authorization: Bearer`, eller angiv `x-oneuptime-token`

Til Airflows OpenLineage-provider:

```bash
AIRFLOW__OPENLINEAGE__TRANSPORT='{"type": "http", "url": "https://oneuptime.com/telemetry/openlineage", "endpoint": "api/v1/lineage", "auth": {"type": "api_key", "apiKey": "YOUR_INGESTION_KEY"}}'
```

For enhver anden OpenLineage-klient angiver du `OPENLINEAGE_URL` og `OPENLINEAGE_API_KEY`. Datasæt matches med tabeller efter OpenLineages navngivningsspecifikation, f.eks. `postgres://host:5432` med `database.schema.table`, `snowflake://account` med `database.schema.table`, `clickhouse://host:8443` med `database.table` og `databricks://workspace-host` med `catalog.schema.table`.

## dbt

Efter `dbt build` (eller run, test, seed eller snapshot) sender du projektets artefakter med [OneUptime-CLI'en](/docs/cli/index):

```bash
npm install -g @oneuptime/cli
export ONEUPTIME_URL=https://oneuptime.com
export ONEUPTIME_TELEMETRY_INGESTION_KEY=<ingestion key>
dbt build
oneuptime dbt upload
```

I CI kører du `oneuptime dbt upload` som trinnet efter buildet, også når buildet fejler, så fejlede tests bliver registreret. Hver tabel, dbt bygger, får et **dbt**-kort på sin Oversigt, sine modellers afstamning og sine tests på fanen **Tjek**; hvert build er en kørsel af projektets pipeline.

## Fivetran og Airbyte

Deres webhooks fortæller, hvornår hver synkronisering starter og slutter. **Pipelines > Forbind Fivetran eller Airbyte** udfylder URL'erne med en af dine indtagelsesnøgler:

- **Fivetran:** en webhook, der er oprettet med Fivetrans REST API, til hændelserne `sync_start` og `sync_end`, til `https://oneuptime.com/telemetry/fivetran/v1/webhook/<ingestion key ID>`, med indtagelsesnøglen som hemmelighed. Fivetran signerer hver levering med den, så nøglen aldrig sendes i URL'en.
- **Airbyte:** arbejdsområdets webhook sat til `https://oneuptime.com/telemetry/airbyte/v1/webhook/<ingestion key>`, slået til for mislykkede og vellykkede synkroniseringer. Giv Airbyte sin egen nøgle.

En Fivetran-synkronisering, der omplanlægges ved et API's hastighedsgrænse, ender som **Omplanlagt**: ikke en fejl, så den tilkalder ingen.

## Jobs i dine spor

Mange pipelines er et Kubernetes CronJob eller en funktion på en timer uden nogen planlægger, der sender afstamning. Deres spor siger det alligevel, uden noget at installere. Hvert femtende minut bliver spans med ressourceattributten `k8s.cronjob.name` eller `k8s.job.name`, eller `faas.name` med en `faas.trigger` på `timer` eller `datasource`, til en pipeline under **Pipelines**:

- En kørsel af et CronJob er dets Kubernetes Job, og en kørsel af en funktion er dens `faas.invocation_id`.
- En kørsel mislykkedes, når den span, der ligger øverst i dens spor, gjorde det. Et kald, der mislykkedes og blev forsøgt igen inde i den, får den ikke til at mislykkes.
- De tabeller, den skrev og læste, kommer fra dens databasespans.

Hver kørsel linker til sit spor, med dets logge. De samme tre monitorer gælder, så et CronJob, der holder op med at køre, ses som forsinket.

## Dashboards i BI-værktøjer

Den reelle følge af dårlige data er det dashboard, nogen åbner. Under **BI-dashboards** tilføjer du dine BI-værktøjer med legitimationsoplysninger, der må læse deres dashboards. Hver time læser Dataobservabilitet hvert dashboard og tabellerne bag det, matcher hver tabel med en overvåget tabel og viser de dashboards, der er bygget på en tabel og på de tabeller, der bygges af den, på dens fane **Afstamning**, på dens advarsler og i Production Review.

| Værktøj | Legitimationsoplysninger |
| --- | --- |
| **Metabase** | `{ "apiKey": "mb_..." }` |
| **Superset** | `{ "username": "...", "password": "..." }` |
| **Tableau** | `{ "tokenName": "...", "tokenSecret": "...", "site": "acme" }` |
| **Looker** | `{ "clientId": "...", "clientSecret": "..." }` |
| **Power BI** | `{ "tenantId": "...", "clientId": "...", "clientSecret": "..." }`, en service principal, der må bruge Power BI's skrivebeskyttede administrator-API'er, med de to lejerindstillinger for metadata fra [Afstamning i Power BI](#afstamning-i-power-bi) slået til for tabellerne bag hver rapport. Både rapporter og dashboards læses, med deres visninger og opdateringer (nedenfor) |
| **Hightouch** | `{ "apiKey": "..." }` |
| **Census** | `{ "apiKey": "...", "region": "us" }` (eller `eu`) |

Hightouch og Census er reverse ETL-værktøjer: en synkronisering, der kopierer en tabel ind i et CRM, afhænger af den tabel, som et dashboard gør, så den læses på samme måde og nævnes på tabellens advarsler.

Kun dashboards' navne og links, de tabeller, de forespørger, og for Power BI hvem der åbner dem, og hvordan deres opdateringer gik, læses: aldrig deres data. En gemt legitimation sendes kun til den adresse, den blev indtastet for: ændres adressen, skal den indtastes igen.

### Visninger og opdateringer i Power BI

For hver Power BI-rapport og hvert Power BI-dashboard viser **BI-dashboards** først, hvor mange gange det blev åbnet de seneste 28 dage, hvornår det sidst blev åbnet, og hvordan den seneste opdatering af dets data gik, med fejlen fra en mislykket opdatering. Hvor mange personer der åbnede det, hvem der åbnede det mest, og dets seneste opdateringer er kolonner, du kan slå til. En tabels fane **Afstamning** siger det samme om hvert dashboard, der bygger på den, med dets ejer og seere under **Mere**.

- **Visninger** kommer fra Power BI's aktivitetslog, læst gennem dens administrator-API til aktivitetshændelser. Power BI gemmer 28 dage af den, besvarer 200 anmodninger i timen og deler hver anmodning op i timer, så OneUptime læser den en time ad gangen: hver timelig læsning tilføjer timerne siden den forrige og går derefter tilbage gennem de 28 dage, nyeste først, med højst 100 anmodninger. Et nyt Power BI-værktøj viser de seneste dage med det samme og alle 28 dage inden for et døgn; indtil da siger visningerne, siden hvornår de tælles. En hændelse kan tage op til en time om at nå loggen, så visningerne er op til to timer bagud. Seere nævnes, som Power BI nævner dem: ved deres e-mailadresse.
- **Opdateringer** af datasæt på en kapacitet (Premium, Premium pr. bruger eller Fabric) kommer fra Power BI's administratorliste over elementer, der kan opdateres: hvert datasæts seneste opdatering med dens fejl, og hvor mange opdateringer der kørte og mislykkedes i de syv dage, Power BI gemmer.
- **Opdateringer af datasæt på delt kapacitet** er ikke på den liste. Power BI viser kun et datasæts opdateringshistorik til dem, der må ændre datasættet, så tilføj service principal'en til dets arbejdsområde som **Bidragyder**, **Medlem** eller **Administrator**, og slå **Service principals can call Fabric public APIs** til for den i udviklerindstillingerne i Fabric-administrationsportalen. OneUptime læser så hver opdatering med dens fejl. Indtil da siger BI-værktøjet, for hvor mange datasæt det ikke kunne læse opdateringerne.
- Et Power BI-dashboard, hvis felter kommer fra flere datasæt, viser den seneste opdatering, der mislykkedes, eller den ældste, hvis ingen mislykkedes: dets data er kun så friske som den.

Visninger og opdateringer på kapaciteter kræver intet ud over administrator-API-adgangen ovenfor: service principal'en i en sikkerhedsgruppe, som **Service principals can access read-only admin APIs** tillader, uden Power BI-tilladelser på appen, der kræver administratorsamtykke. Når visninger eller opdateringer ikke kan læses, bliver dashboards stadig læst og bevaret, BI-værktøjet siger, hvad der blev sprunget over og hvorfor, og den næste læsning prøver igen.

### Advarsler ved mislykkede opdateringer

Slå **Alert on Failed Refreshes** til, når du tilføjer eller redigerer et Power BI-værktøj (et nyt starter med den slået til), og OneUptime holder én monitor for værktøjet under **Monitorer**, opkaldt efter det. Monitoren åbner en advarsel for hvert datasæt, hvis seneste opdatering mislykkedes eller blev annulleret, med datasættet og dets arbejdsområde i advarslens titel, og løser den, så snart en senere opdatering er fuldført. Et datasæt, der udgives senere, overvåges, så snart det bliver læst. Slår du kontakten fra eller fjerner værktøjet, fjernes monitoren; indtil da er den en almindelig monitor med sine ejere, vagtpolitikker og vedligeholdelsesvinduer. Monitoren oprettes med tilladelserne hos den, der gemmer værktøjet, også via API'et, hvor et nyt værktøj starter med kontakten slået fra. Kunne den ikke oprettes, siger listen over BI-værktøjer, at ingen får besked endnu, og **Opsæt advarsel** opretter den.

Mislykkede opdateringer bruger ikke pipeline-monitorerne. Et datasæt, hvis opdatering mislykkedes, bliver ved med at vise dataene fra sin seneste fuldførte opdatering, indtil en senere bliver fuldført, så dets advarsel forbliver åben indtil da, hvor en mislykket kørsels advarsel forsvinder en time efter kørslen. Og opdateringer læses én gang i timen: en opdatering, der læses op til en time efter, at den sluttede, ville ofte falde uden for den time, **Pipeline Run Failed** kigger på, et datasæt, der opdateres hver halve time, ville hele tiden blive **Pipeline Is Late**, og en opdatering, der var slut, men endnu ikke læst, ville ligne **Pipeline Run Unusually Long**.

- Ved hver timelig læsning bevares de datasæt, hvis seneste afsluttede opdatering mislykkedes eller blev annulleret. Hvert femte minut skriver hvert af dem `oneuptime.data.bi.refresh_failed`, 1 så længe det fejler og 0 i timen efter, at en senere opdatering er fuldført, og monitoren læser det, så én fejl åbner én advarsel, uanset hvor mange timelige læsninger der ser den.
- En fejl ses ved næste timelige læsning: dens advarsel åbner op til en time efter, at opdateringen mislykkedes, og løses op til en time efter, at en senere opdatering blev fuldført.
- En opdatering, der stadig kører, ændrer intet: advarslen for et datasæt, hvis opdatering mislykkedes, forbliver åben, mens dets næste opdatering kører, og løses først, når en opdatering er fuldført.
- På en kapacitet giver Power BI's liste over elementer, der kan opdateres, kun hvert datasæts seneste opdatering, så en opdatering, der mislykkedes og blev fulgt af en fuldført inden for samme time, ses aldrig: til den tid er dataene friske igen.
- Datasæt på delt kapacitet giver kun advarsler, hvor deres opdateringer kan læses (ovenfor), og et datasæt, hvis opdateringer ikke kunne læses, beholder sin advarsel, som den var, indtil de kan.

## Pipelines

Hvert job, dbt-projekt og hver synkronisering vises under **Pipelines**, med sine kørsler: hvornår hver startede og sluttede, hvor lang tid den tog, hvilket forsøg den var, hvor planlæggeren oplyser det (Airflows try number), og fejlen for en mislykket kørsel. Efter fem kørsler lærer hver pipeline af sine egne kørsler, hvor lang tid en kørsel plejer at tage, og hvor lang tid der går mellem kørslerne efter dens tidsplan. En pipelines side anbefaler fire monitorer:

- **Pipeline Run Failed**: en kørsel mislykkedes eller blev afbrudt.
- **Pipeline Run Unusually Long**: en kørsel har taget dobbelt så lang tid som normalt eller mere, tjekket hvert femte minut, mens den kører, så en kørsel, der hænger, opdages, før den slutter.
- **Pipeline Is Late**: ingen kørsel er startet i længere tid, end tidsplanen tillader.
- **Pipeline Stopped by Circuit Breaker**: circuit breakeren svarede stop, og stoppet varer, indtil den svarer go, eller en kørsel starter.

En pipelines fane **Ejere** nævner de personer og teams, der passer den, og dens advarsler går til dem. **Oversigt** og **Problemer** nævner ejerne af en pipeline, der fejlede eller er forsinket, eller viser **Ingen ejer** med en måde at tilføje en på.

**Ejerregler** kan navngive en pipelines ejere for dig. På deres fane **Pipelineregler** matcher en regel en pipeline med et regulært udtryk på dens navn, som `orders_daily.load_orders`, eller på dens navnerum, hvor den kører, som `airflow://prod`, og tilføjer sine personer og teams som pipelinens ejere, når OneUptime første gang ser pipelinen. For at tilføje dem til de pipelines, du allerede har, skal du åbne reglen og vælge **Kør nu**.

En pipelines side tegner dens **Afstamning**, det første sted at kigge, når en kørsel mislykkes eller er forsinket: til venstre de tabeller, den læser, til højre de tabeller, den skriver, pipelinen imellem, og hvert kort viser, hvordan det står til nu. Vælg flere trin for at se, hvad tabellerne er bygget af, og hvad der er bygget af dem, og åbn en hvilken som helst tabel for at se dens egen fane **Afstamning**. Et tal for tabeller, der ikke er tegnet, på pipelinens kort eller på en tabels, tegner også her flere af dem på stedet. Vælg en af de kolonner, den skriver, for at følge den hen over pipelinen: op til kolonnen i hver læst tabel, den er bygget fra, og ned til hver tabel, den skriver den til.

## Circuit breakers

En kontrol, der fejler, eller en forsinket tabel giver dens ejere besked, men de pipelines, der læser tabellen, ville stadig køre og kopiere de dårlige data videre. En circuit breaker stopper dem først: pipelinens første trin spørger OneUptime, om de tabeller, den læser, er sunde, og resten kører kun, når svaret er go.

- En kontrol, der fejler, på en tabel, som pipelinen læser, stopper den altid: en kontrol, hvis advarsel er åben, eller en dbt-test, der fejlede.
- En forsinket tabel stopper den også, så snart **Stop, når en tabel, den læser, er forsinket** er slået til på pipelinens side **Circuit breaker**. Det er slået fra for alle pipelines, da en forsinket tabel også bare kan betyde en stille dag.
- En kontrol, der ikke kunne køre eller ikke har kørt endnu, og en tabel uden kontroller, stopper intet.

Trinnet spørger med en projekt-API-nøgle, der må læse Dataobservabilitet, og navngiver pipelinen som `namespace/name`, kun med dens navn eller med dens ID. Circuit breakeren læser de tabeller, pipelinen læser, ud fra dens afstamning. En forespørgsel kan også navngive `tables`, eller kun dem, hver som `schema.table`, kun med dens navn eller med dens ID; et navn, der ikke matcher nogen tabel, kommer tilbage i `notFound` og tælles aldrig som en tabel, der bestod. En tabel, som pipelinen sidst læste mere end 30 dage før sin seneste kørsel, bliver ikke længere vurderet; navngiv den i `tables`, hvis pipelinen stadig læser den af og til. Kun de tabeller, som API-nøglen må læse, bliver vurderet.

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "airflow://prod/orders_daily.load_orders", "failWithStatusCode": true}'
```

Svarets `verdict` er `go` eller `stop`. `reasons` viser hver kontrol, der fejler, med dens tabel, og hver forsinket tabel med hvor forsinket den er; `tables` viser hver vurderet tabel; og `answer` siger det samme i et par sætninger til trinnets log. Med `failWithStatusCode` svarer et stop med HTTP 412, så `curl -f` får trinnet til at fejle. Send `stopsOnLateTables` som `true` eller `false` for at bestemme for én forespørgsel, og `dryRun` som `true` for at spørge, uden at svaret gemmes.

Sæt i Airflow en `ShortCircuitOperator` før de opgaver, der læser tabellerne: når dens funktion returnerer false, springes alle opgaver efter den over.

```python title="orders_daily.py"
import os

import requests
from airflow.operators.python import ShortCircuitOperator


def inputs_are_healthy() -> bool:
    response = requests.post(
        "https://oneuptime.com/api/data-observability/circuit-breaker",
        headers={"ApiKey": os.environ["ONEUPTIME_API_KEY"]},
        json={"pipeline": "airflow://prod/orders_daily.load_orders"},
        timeout=30,
    )
    response.raise_for_status()
    answer = response.json()
    print(answer["answer"])
    return answer["verdict"] == "go"


check_inputs = ShortCircuitOperator(
    task_id="check_inputs",
    python_callable=inputs_are_healthy,
)

check_inputs >> load_orders
```

dbts `on-run-start`-hooks kører SQL i dit warehouse, ikke webforespørgsler, så spørg i det trin, der starter dbt: et CI-job, en cron-linje eller den opgave, der kører det. Et dbt-projekts pipeline hedder `dbt/` efterfulgt af projektets navn.

```bash
curl -sSf https://oneuptime.com/api/data-observability/circuit-breaker \
  -H "ApiKey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"pipeline": "dbt/analytics", "failWithStatusCode": true}' \
  && dbt build
```

En forespørgsel, der navngiver en pipeline, gemmes på den, medmindre det er en prøvekørsel. Så længe circuit breakeren har stoppet en pipeline, siger dens side **Circuit breaker**, siden hvornår og hvorfor, dens **Oversigt** åbner med stoppet, og **Kræver handling** og **Problemer** viser den som stoppet i stedet for dens fejlede eller forsinkede kørsel. Stoppet slutter, når circuit breakeren næste gang svarer go, eller når en kørsel starter efter det. Samme side har **Test nu**, som spørger circuit breakeren, uden at svaret gemmes, og trinnet til curl, Airflow og dbt med pipelinens navn udfyldt.

For at høre om et stop skal du tilføje **Pipeline Stopped by Circuit Breaker** fra pipelinens **Anbefalinger**. Dens advarsel åbner, når circuit breakeren svarer stop, går til pipelinens ejere, forbliver åben, så længe stoppet gemmes, og løses, når stoppet slutter. Den læser pipelinens metrik `oneuptime.data.pipeline.circuit_breaker_stopped`: 1, så længe circuit breakeren har stoppet den, og 0, når den ikke har, skrevet når circuit breakeren svarer og derefter hvert femte minut.

Så længe Dataobservabilitet er slået fra på serveren, svarer circuit breakeren go og gemmer intet: at slå et produkt fra stopper aldrig en pipeline.

## Én advarsel pr. årsag

Når en tabel bliver forældet, bliver hver tabel, der er bygget af den, også forældet. Før en dataadvarsel åbnes, slår OneUptime op i afstamningen efter en advarsel, der allerede er åben på det, dens tabel eller pipeline er bygget af: tabellerne opstrøms, de pipelines, der skriver til dem, og de databaser, de ligger i, op til fem trin op. Finder den en, er den nye advarsel en følge af den advarsel:

- Den starter som **bekræftet**, så ingen tilkaldes to gange for ét problem, og genopretter sig selv, når dens data gør det.
- Dens feed og dens **Data**-kort viser, hvilken advarsel der forårsagede den, og den slutter sig til årsagens episode.

Blev ingen tilkaldt for årsagen, tilkalder den nye advarsel som enhver anden. En advarsel om en hel database gælder kun som årsag, når den siger, at databasen ikke læses længere, som **Table Health Stopped Reporting** gør.

Årsagens **Data**-kort viser dens **Nedstrøms påvirkning**: hver advarsel, den forårsagede. En tabeladvarsels kort viser også de tjenester, der skriver til tabellen, med deres mislykkede skrivninger og deres udrulninger og andre ændringer i døgnet før advarslen.

Under **Data**-kortet tegner en advarsels side dens **Afstamning**: omkring dens tabel, som tabellens fane **Afstamning** tegner den, eller omkring dens pipeline. Vejen op til den advarsel, der forårsagede den, og ned til hver advarsel, den forårsagede, er fremhævet - årsagens tabel eller pipeline markeret med **Årsag**, hver forårsaget advarsels med **Følge** - og resten tones ned, så den, der åbner den, kan se, hvor i kæden problemet begyndte. Ligger årsagen på en pipeline, der er tegnet på en pil, står der **Årsag** under pipelinens navn på pilen. Handler årsagen om en hel database, eller ligger den længere oppe, end diagrammet når, siger kortet det med ord. En advarsel fra en kontrol af én kolonne, som en kontrol af typen Andel NULL på `customer_id`, åbner med den kolonne fulgt ved siden af disse veje, som på tabellens fane **Afstamning**: hvor den kommer fra, og hvor den går hen, navngivet på hver tabel. Vælg en anden af tabellens kolonner dér, eller ryd den for kun at se vejene. **Udforsk afstamning** åbner tabellens fane **Afstamning** eller pipelinens side. En forårsaget advarsel på en pipeline, der er tegnet på en pil, siger **Følge** der på samme måde, og kolonnevælgeren tilbyder først kontrollens kolonne og derefter tabellens øvrige kolonner i dens egen rækkefølge.

Den, der ikke må se den advarsel, der forårsagede den, får hverken **Data**-kortet eller afstamningen, og en forårsaget advarsel, som vedkommende ikke må se, bliver hverken fremhævet eller talt med.

## Afstamning i Power BI

**Matchede tabeller** på hvert BI-værktøj siger, hvor mange overvågede tabeller dets dashboards er bygget på, og under det det første, der forhindrer resten i at blive matchet. **See Why** viser, hvad den seneste læsning fandt, og hvad du skal gøre: databaser, som dine dashboards læser, og som ikke er forbundet til OneUptime, hver kun en **Connect Database** væk med sin type og adresse udfyldt; tabeller, som en forbundet database ikke overvåger, og som kan være udeladt af dens scanning eller ikke indsamlet endnu; og kilder, der ikke er en database, såsom filer og websider. For Power BI nævner den også en lejerindstilling, der er slået fra, dataflows, hvis definitioner Power BI ikke ville eksportere, eller som stadig er ved at blive læst, og datasæt, som Power BI ikke kan beskrive. **Bygger på** på hvert dashboard siger, hvilke datasæt det viser, og hvor deres data kommer fra, som Power BI angiver det.

OneUptime læser hvert Power BI-datasæt fra Power BI's metadatascanning med den Power Query, der ligger bag hver af dets tabeller:

- **Den database, en connector nævner**: SQL Server og Azure SQL (`Sql.Database`), PostgreSQL, MySQL, Oracle, Amazon Redshift, Snowflake, Google BigQuery, Databricks, Amazon Athena og Microsoft Dataverse samt det skema og den tabel, dens navigation vælger.
- **SQL, som en forespørgsel kører**: en connectors indstilling **SQL statement**, `Value.NativeQuery` og `Odbc.Query`, og tabellerne efter hver `FROM` og `JOIN`.
- **Parametre og delte forespørgsler**: en parameter gælder overalt, hvor den nævnes, og en tabel, der læser en staging-forespørgsel, læser det, den forespørgsel læser.
- **Sammensatte modeller** viser tabellerne i de datasæt, de er bygget på.
- **Dataflows**: et datasæt, der er bygget på et dataflow, læser det, dataflowets entitet læser. OneUptime eksporterer definitionen af hvert dataflow gennem Power BI's administrator-API, som ikke kræver mere end administrator-API-adgangen ovenfor, og læser entitetens forespørgsel i definitionen på samme måde som et datasæts, sammenkædede entiteter medregnet. Et dataflow eksporteres én gang og igen, når det ændres, eller en dag efter, at en eksport er mislykkedes: højst 60 pr. læsning, inden for Power BI's grænse på 200 i timen, så en lejer med mange dataflows bliver læst igennem i løbet af nogle timer.
- **Dataverses OData-connectorer**: `Cds.Entities` og `Cds.Contents` fra den ældre Common Data Service-connector samt `Dataverse.Contents` navngiver en tabel efter dens entitetssæt (`accounts`), mens OneUptime gemmer en Dataverse-tabel under dens logiske navn (`account`). Hver indsamling fra et Dataverse-miljø gemmer navnet på hver tabels entitetssæt sammen med tabellen, uanset om det er OneUptime eller en sonde, der indsamler miljøet, og en rapports tabeller matches via disse navne. En ældre sonde sender dem ikke med: indtil den er opdateret, nævner **See Why** de tabeller, der derfor ikke bliver matchet.

En rapport viser sit datasæts tabeller, og et dashboard tabellerne i datasættene bag dets felter. Hvor dataene kommer fra - en databases server og navn, en fils sti, en webadresse - kommer fra scanningens datakilder, som ikke kræver mere end administrator-API-adgangen ovenfor.

Power BI returnerer først et datasæts tabeller, når en Fabric-administrator slår to lejerindstillinger til i administrationsportalen under **Tenant settings > Admin API settings** for den sikkerhedsgruppe, som service principal'en er med i:

- **Enhance admin APIs responses with detailed metadata**: hvert datasæts tabeller.
- **Enhance admin APIs responses with DAX and mashup expressions**: de forespørgsler, der indlæser dem, og som siger, hvilke databasetabeller de læser.

Power BI beskriver så et datasæt, når det er blevet opdateret eller genudgivet; et, der kun bruger DirectQuery, når nogen har åbnet en rapport på det. Det beskriver aldrig realtidsdatasæt, datasæt med en liveforbindelse til Analysis Services, Excel-projektmapper eller datasæt over 1 GB på delt kapacitet.

Hver tabel matches med en overvåget tabel ud fra sit navn, sit skema og sin database, og en server ud fra sit korte eller fulde navn. En tabel fra en anden databasemotor matches aldrig, og det gør en tabel i en anden database heller ikke: en rapport på `Sales.dbo.Orders` knyttes ikke til `Archive.dbo.Orders`, fordi kun `Archive` overvåges.

Den første læsning scanner hele lejeren. Derefter scanner hver timelig læsning kun de arbejdsområder, der er ændret siden den forrige læsning. Én gang om dagen henter den også listen over hele lejeren, hvilket fjerner rapporter og arbejdsområder, der ikke længere findes, og scanner de arbejdsområder, hvis datasæt kom uden deres tabeller eller de forespørgsler, der indlæser dem, så de kommer, når Power BI beskriver datasættene, og dem, hvis seneste scanning er ældst, så hvert arbejdsområde scannes mindst én gang om ugen; **Læs nu** scanner kun det, der er ændret. OneUptime kører op til 16 scanninger ad gangen med op til 100 arbejdsområder i hver, som Power BI tillader, og scanningerne af en stor lejer kan tage flere minutter: den timelige læsning venter op til 20 minutter på dem, og **Læs nu** op til 4. Et arbejdsområde, hvis scanning mislykkedes eller ikke blev færdig, beholder det, der blev læst af det, og BI-værktøjets besked siger det. Den næste læsning scanner det igen, hvis scanningen mislykkedes; en scanning, der ikke blev færdig, startes ikke forfra, men samles op, og dens resultat læses, når Power BI har gjort den færdig, inden for de 24 timer, Power BI gemmer resultatet af en scanning. I en lejer, der er for stor til at gemme hvert arbejdsområdes scanning helt, gemmer OneUptime hele scanningerne af de arbejdsområder, som dets dashboards har brug for, og samler stadig scanninger op, der ikke blev færdige.

[Opdateringer](#visninger-og-opdateringer-i-power-bi) læses adskilt fra tabellerne: en besked om, at nogle datasæts opdateringer ikke kunne læses, siger intet om deres tabeller.

## Før en ændring flettes

Når en pull request ændrer en overvåget tabel, siger [Production Review](/docs/ai/ai-agent) på pull requesten, hvad der afhænger af den: de tjenester, der læser den, de tabeller, der er bygget af den, de dashboards, der ligger på den, og dens dataprodukter. En tabel med en kopi på en database markeret som Staging siger også, hvordan kopien adskiller sig: dens rækker, dens kolonner og det, tabellens tjek læser dér, kørt på stedet. På en database, som kun en sonde kan nå, udelades tjekkene, og den siger det.

## Næste trin

:::cards
- [Dataprodukter](/docs/data-observability/data-products): Aktualitets-SLA'er over de tabeller, folk bruger.
- [OneUptime AI og API'et](/docs/data-observability/ai-and-api): Undersøgelser, der tager udgangspunkt i en tabels skrivere og kørsler. I Spørg AI og via AI-agenter kan du spørge, hvad en tabel er bygget af.
:::
