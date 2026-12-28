# Datasikkerhet

Datasikkerhet finner de sensitive dataene bedriften din oppbevarer – i bucketer i skyen, databaser og datavarehus, og i telemetrien du sender til OneUptime – og forteller deg hva som er galt med måten de oppbevares på. Den finner datalagrene selv, leser hvordan hvert av dem er satt opp, tar prøver av innholdet, og åpner et problem for alt som er galt, rangert etter risiko.

Den svarer på fire spørsmål:

:::cards
- [Hvor er de sensitive dataene våre?](/docs/data-security/data-types): 143 datatyper, fra kortnumre og nasjonale ID-er til API-nøkler, funnet i bucketer, tabeller og telemetri.
- [Er de eksponert?](/docs/data-security/checks-and-issues): 35 kontroller av hvert datalager: offentlig tilgang, kryptering, sikkerhetskopier, logging, hemmeligheter og kopier.
- [Hvem kan nå dem, og hvor havner de?](/docs/data-security/flows-access-residency): Hver identitet som kan nå hvert datalager, den mest risikable først, hvilke tjenester som bruker det, og hvilke AI-leverandører og verter dataene når.
- [Oppfyller de reglene våre?](/docs/data-security/compliance): Residensregler, og ni rammeverk vurdert ut fra det skanningene fant.
:::

## Slik fungerer det

```mermaid title="Fra kontoene dine til et problem noen løser"
flowchart TB
    sources["Skykontoer, databaser<br/>og telemetrien din"] --> discover["Discovery finner<br/>hvert datalager"]
    discover --> read["Konfigurasjon lest<br/>og innholdsprøver"]
    read --> classify["Datatyper funnet,<br/>prøver maskert"]
    classify --> checks["Kontroller av hvert lager"]
    checks --> issues["Problemer, rangert etter risiko"]
    issues --> soc["Sikkerhetssaker"]
    issues --> oncall["Varsler og vakt"]
    issues --> owners["E-post til eiere"]
```

1. **Oppdagelse** finner datalagrene OneUptime allerede kjenner til: skyinventaret ditt, databasene Database-produktet overvåker, databasene tjenestene dine snakker med på tjenestekartet, og telemetrien til hver tjeneste. Du legger bare til et datalager manuelt når ingen kilde viser det.
2. **Konfigurasjonslesingen** spør hver sky hvordan hvert datalager er satt opp: hvem som kan nå det, og hvordan det er kryptert, sikkerhetskopiert og logget. Den leser innstillinger, aldri data.
3. **Innholdsprøver** leser litt av det et datalager inneholder, der du tillater det: noen få objekter av hver type i en bucket, noen rader fra hver tabell, de nyeste postene i telemetrien til hver tjeneste.
4. **Klassifisering** finner sensitive verdier i prøvene, og beholder tellinger og maskerte prøver, aldri en verdi.
5. **Sjekker** avgjør hva som er galt med hvert datalager, og hvor alvorlig det er for dataene det inneholder. Hver kontroll som feiler, åpner et problem, som lukkes av seg selv når kontrollen består.

## Hva som gjør den annerledes

- **Telemetrien din er et datalager.** Loggene, trasene, målingene, unntakene, øktavspillingene og AI-samtalene til hver tjeneste kontrolleres som en bucket, hver time. En e-postadresse i en logglinje er et funn, og **Rens** maskerer den ved inntak fra da av. Se [Sensitive data i telemetri](/docs/data-security/telemetry).
- **Dataflyt kommer fra ekte trafikk.** Tjenestekartet viser hvilken tjeneste som bruker hvilken database, AI-kall navngir leverandøren de når, og kopier av produksjonsdata finnes ved å sammenligne fingeravtrykk. Se [Dataflyt, tilgang og residens](/docs/data-security/flows-access-residency).
- **Tilgang leses fra begge sider.** Datasikkerhet leser hvem hvert datalagers egne innstillinger slipper inn, og på AWS hva hver rolle og hver bruker kan nå gjennom IAM-policyene sine, og når hver sist ble brukt. **Tilgang** rangerer hver identitet etter skaden den kunne gjøre, og tilgang til sensitive data som ikke er brukt på 90 dager, er et problem. Se [Hvem som kan nå et datalager](/docs/data-security/flows-access-residency#hvem-som-kan-nå-et-datalager).
- **Bevis maskeres, alltid.** Et funn beholder tellinger og høyst tre maskerte prøver, som `j***@e******.com`, maskert inne i skanneren før noe forlater den. Slår du av prøver, beholder det bare tellinger.
- **Skanneren er åpen kildekode.** Mønsteret, kontrollsummen, kontekstordene og testverdiene til hver datatype ligger i OneUptimes kildekode, så du kan lese nøyaktig hva som gir et funn. Den samme koden kjører på OneUptimes workers, på en sonde og i boksen **Test det**.
- **Den fungerer sammen med resten av OneUptime.** Et kritisk problem åpner en sikkerhetssak på datalageret, så [Security Operations](/docs/telemetry/security-cases) behandler det som enhver annen trussel, og enhver sikkerhetssak viser de sensitive dataene som brukerne og rollene dens kan nå. Det kan opprette et varsel som tilkaller den som har vakt, og det sender e-post til eierne av datalageret. Se [Integrasjoner for Datasikkerhet](/docs/data-security/integrations).
- **OneUptime AI hjelper deg å fikse det.** **Analyser problemet** forteller om et problem er reelt, hva det setter i fare, hva fiksen ville ødelegge og den korteste veien til fikset, **Fiks med AI** åpner en pull request i infrastrukturkoden din, og OneUptime AI foreslår hva et felt som ingen detektor kunne plassere, inneholder, slik at et menneske kan bekrefte det. Den får aldri tilsendt dataene dine: se [OneUptime AI i Datasikkerhet](/docs/data-security/ai).

## Før du begynner

- **En rolle som kan sette det opp.** Prosjekteier, Prosjektadministrator og Sikkerhetsadministrator endrer innstillingene for Datasikkerhet. Sikkerhetsmedlem behandler problemer og skanner datalagre, og Sikkerhetsleser leser det den har funnet. Andre roller ser ingenting av det med mindre teamet deres får tillatelsene for det: hvilke bucketer som inneholder kortnumre, er nøyaktig det en angriper vil vite. Se [Roller](/docs/permissions/reference#roller).
- **En skykonto å lese, eller et datalager du drifter selv.** Datasikkerhet leser en skykonto gjennom en [skytilkobling](/docs/telemetry/cloud-accounts), og en database eller en søkeklynge du drifter selv gjennom en skrivebeskyttet tilkoblingsstreng. Telemetri trenger ingenting: den skannes hver time.

## Kom i gang

:::steps
### Koble til en skykonto

Gå til **Sky → Koble til** og velg skyen din. Er kontoen allerede koblet til, velger du i stedet **Rediger** på tilkoblingen. [Koble til en skykonto](/docs/telemetry/cloud-accounts) går gjennom hver sky.

### Velg nivå for datasikkerhet

Under **Flere felt** setter du **Datasikkerhet** til **Bare konfigurasjon** for å kontrollere hvordan hvert datalager er satt opp, eller til **Konfigurasjon og innholdsprøver** for også å finne de sensitive dataene i dem. Kommandoen skjemaet viser, endres etter valget ditt: kjør den i skyens shell, slik skjemaet sier. [Sett opp Datasikkerhet](/docs/data-security/setup) viser nøyaktig hva hvert nivå gir tilgang til, og [Koble til en skykonto](/docs/telemetry/cloud-accounts#datasikkerhet) viser kommandoen for hvert nivå.

### Gå gjennom problemene

Åpne **Datasikkerhet**. Datalagre vises under **Datalagre** etter hvert som discovery finner dem, hvert 15. minutt, og konfigurasjonen til en tilkobling leses innen en time. Problemer åpnes under **Problemer** så snart en lesing eller en skanning er ferdig, hvert med sin risikoscore, og **Oversikt** viser de fem mest risikable. Hvert problem sier hva som er galt, hvorfor det betyr noe og hvordan det fikses, med kommandoene for skyen din.
:::

## Hva som regnes som et datalager

| Hvor | Datalagre | Innholdsprøver |
| --- | --- | --- |
| AWS | AWS S3 Bucket, AWS RDS Instance, AWS Aurora Cluster, AWS RDS Snapshot, AWS DynamoDB Table, AWS Redshift Cluster, AWS DocumentDB Cluster, AWS OpenSearch Domain, AWS ElastiCache Cluster, AWS EFS File System, Amazon Athena | AWS S3 Bucket |
| Azure | Azure Storage Account, Azure SQL Database, Azure Cosmos DB Account, Azure PostgreSQL Server, Azure MySQL Server | Azure Storage Account |
| Google Cloud | Google Cloud Storage Bucket, Google Cloud SQL Instance, Google BigQuery Dataset, Google Firestore Database, Google Spanner Instance, Google Bigtable Instance | Google Cloud Storage Bucket, Google BigQuery Dataset |
| Datalagre du drifter selv | PostgreSQL, MySQL, MongoDB, SQL Server, Oracle, Redis, Elasticsearch, OpenSearch, Snowflake, ClickHouse, Databricks, Microsoft Dataverse | PostgreSQL, MySQL, SQL Server, Elasticsearch, OpenSearch |
| OneUptime | Logger, traser, unntak, øktavspillinger, AI-samtaler, målinger, sikkerhetshendelser, Network Flows, sikkerhetsadressehvelv, sikkerhetsbrukerhvelv | Logger, traser, unntak, øktavspillinger, AI-samtaler, målinger |

Hvert datalager får kontrollene som gjelder for typen, ut fra det OneUptime kan lese av det. Et datalager i en skykonto leses fra skyens egne innstillinger, så det kontrolleres enten innholdet kan prøvetas eller ikke: en offentlig bucket eller en ukryptert database er et problem uansett hva den inneholder. Et datalager du drifter selv, har ingen slike innstillinger som OneUptime kan lese: en Elasticsearch- eller OpenSearch-klynge blir ved hver innholdsskanning spurt på sin egen adresse om den svarer uten påloggingsinformasjon, og hvordan de andre typene kan nås, kontrolleres ikke (se [Hva OneUptime kontrollerer på et datalager du drifter selv](/docs/data-security/setup#hva-oneuptime-kontrollerer-på-et-datalager-du-drifter-selv)). **Innstillinger** for hvert datalager viser under **Hva OneUptime kontrollerer** hva som kontrolleres på det, og hva som ikke gjør det. Sikkerhetshendelser, Network Flows og sikkerhetsadressehvelvet er OneUptimes egne, oppbevart for sikkerheten din: oppgitt, aldri skannet eller kontrollert (se [Datalagre OneUptime oppbevarer for sikkerheten din](/docs/data-security/compliance#datalagre-oneuptime-oppbevarer-for-sikkerheten-din)).

Et datalager arkiveres, med historikken sin, når kilden ikke lenger viser det, og de åpne problemene på det blir løst: **Arkiverte datalagre**, nederst i menyen til Datasikkerhet, tar vare på det. Det kommer tilbake av seg selv hvis kilden viser det igjen, og et problem der kontrollen fortsatt feiler, åpnes igjen.

Et datalagers **Tidslinje** viser hva som har skjedd med det, og hvem som gjorde det: når det ble funnet eller lagt til, hver endring i innstillingene og eierne, når det ble arkivert eller kom tilbake, og hver endring gjort gjennom skytilkoblingen, fra et problem eller en playbook.

## Hvor ofte den kjører

| Hva | Når |
| --- | --- |
| Finn nye datalagre | Hvert 15. minutt |
| Les konfigurasjonen til en skytilkobling | Én gang om dagen, og innen en time etter at CloudTrail registrerer en endring i tilgang, kryptering, sikkerhetskopier eller deling for et datalager i en av dens AWS-kontoer, men tidligst 3 timer etter forrige lesing av den kontoen. I en AWS-organisasjon leses bare kontoene med en slik endring |
| Ta prøver av innholdet i et datalager | Hver 24. time, eller så ofte som **Skanneintervall (timer)** sier |
| Ta prøver av telemetrien til hver tjeneste | Hver time, den siste timen av den |
| Spørre en søkeklynge du drifter selv om den svarer uten påloggingsinformasjon | Ved hver av innholdsskanningene dens |
| Kontroller hvert datalager igjen | Etter hver lesing og skanning, etter at du endrer noe en kontroll avhenger av, og én gang om dagen |

**Skann nå** på et datalager tar prøver av innholdet med en gang, og spør en søkeklynge du drifter selv på nytt om den svarer uten påloggingsinformasjon. **Kontroller nå** leser konfigurasjonen til et datalager i en skykonto på nytt, og kjører kontrollene til datalageret på nytt.

## Neste steg

:::cards
- [Sett opp Datasikkerhet](/docs/data-security/setup): De tre nivåene, tillatelsene hvert av dem gir, og skanning av dine egne databaser.
- [Sensitive datatyper](/docs/data-security/data-types): Hvordan en verdi blir funnet, og hver datatype Datasikkerhet kjenner.
- [Kontroller og problemer i Datasikkerhet](/docs/data-security/checks-and-issues): Hver kontroll, risikoscoren og hva som skjer med et problem.
- [Integrasjoner for Datasikkerhet](/docs/data-security/integrations): Sikkerhetssaker, varsler, eiere, arbeidsflyter og OneUptime AI.
:::
