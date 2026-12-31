# Enterprise Edition

OneUptime bygges fra ett repository og leveres i to utgaver:

- **Community Edition**: hele plattformen for overvåking, hendelser og observerbarhet, inkludert enkel pålogging med SAML og OpenID Connect, åpen kildekode under Apache 2.0-lisensen og gratis å drifte selv i enhver skala.
- **Enterprise Edition**: Community Edition pluss enterprise-modulene i repositoriets mappe [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee). Modulene legger til SCIM-klargjøring og funksjoner for styring og administrasjon av instansen. De er lisensiert under [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), og bruk i produksjon krever en Enterprise-lisens for antallet brukere du har.

De to utgavene er separate container-images. Community-imaget inneholder ingen kode fra `ee/`. OneUptime Cloud kjører Enterprise Edition, og i skyen avgjør abonnementet ditt hvilke av disse funksjonene du får.

```mermaid title="Ett repository, to images"
flowchart TB
    Core["Alt utenfor ee/<br/>Apache 2.0-lisensen"]
    Modules["Modulene i ee/<br/>OneUptime Enterprise License"]
    Community["Community-image<br/>APP_TAG=release"]
    Enterprise["Enterprise-image<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **Enkel pålogging finnes i alle utgaver.** Pålogging med SAML og OIDC for prosjekter og statussider, global SSO og "Require SSO to sign in" er en del av Community Edition, og ingen lisenstilstand slår dem av.

Denne siden beskriver hva hver utgave inneholder, hvordan du kjører Enterprise Edition, hvordan lisensiering fungerer, og hva som skjer når du bytter utgave.

:::cards
- [Sammenlign utgavene](#hva-hver-utgave-inneholder): Hva Enterprise Edition legger til.
- [Kjør Enterprise-imaget](#kjøre-enterprise-edition): Én innstilling, på Kubernetes eller Docker Compose.
- [Aktiver en lisens](#lisensiering): Nettbasert med en nøkkel, eller offline med et signert token.
- [Når en lisens utløper](#når-en-lisens-utløper-eller-mangler): Hva som stopper, hva som aldri stopper, og hvordan det kommer tilbake.
:::

## Hva hver utgave inneholder

| Funksjon | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Overvåking, varsler, hendelser, vakt, statussider, logger, målinger, sporinger, unntak, dashbord, arbeidsflyter, KI-funksjoner, API og Terraform | Ja | Ja | Alle abonnementer |
| Pålogging med passord, tofaktorautentisering, team, innebygde roller og API-nøkler | Ja | Ja | Alle abonnementer |
| [SAML-SSO og OpenID Connect](/docs/identity/sso) for pålogging i prosjekter | Ja | Ja | Abonnementet Scale og høyere |
| SAML-SSO og OpenID Connect for pålogging på private statussider | Ja | Ja | Abonnementet Scale og høyere |
| [Global SSO og OIDC (for hele instansen)](/docs/identity/global-sso) | Ja | Ja | Ikke aktuelt |
| [SCIM-klargjøring](/docs/identity/scim) for prosjekter og statussider | Nei | Ja | Abonnementet Scale og høyere |
| Innstillinger for teamsamsvar | Nei | Ja | Abonnementet Scale og høyere |
| Revisjonslogger | Nei | Ja | Abonnementet Enterprise |
| Overstyringer av oppbevaring: oppbevaring etter telemetritype (logger, sporinger, målinger, profiler, med regler etter loggalvorlighet og sporingsstatus) og oppbevaring per tjeneste og per ressurs | Nei | Ja | Abonnementet Scale og høyere |
| Egendefinerte roller: sett med tillatelser du gir navn én gang og gir til team og API-nøkler | Nei | Ja | Abonnementet Scale og høyere |
| IP-tillatelseslister for statussider, offentlige dashbord og skjemaer | Nei | Ja | Abonnementet Scale og høyere |
| Tilgangskontroll for statussider: hvor lenge lesere av en privat statusside forblir pålogget, og hvem som kan abonnere | Nei | Ja | Abonnementet Scale og høyere |
| Skjule "Powered by OneUptime" på statussider | Nei | Ja | Abonnementet Scale og høyere |
| Administrasjonens dashbord under **OneUptime-tilstand**: oversikt over instansen, bakgrunnskøer, PostgreSQL, Valkey, ClickHouse-klynge og telemetriinntak | Nei | Ja | Ikke aktuelt |
| Administrasjonens **Spørringskonsoll** | Nei | Ja | Ikke tilgjengelig |
| Helsevarsler for PostgreSQL og Valkey (Redis) | Nei | Ja | Ikke aktuelt |
| [Sikkerhetskopier](/docs/installation/backups) av PostgreSQL og ClickHouse til din egen lagring, etter en tidsplan, med gjenoppretting | Nei | Ja | Ikke aktuelt |
| [Egendefinerte varslingskanaler](/docs/self-hosted/custom-notification-channels): varsle folk gjennom din egen tjeneste, for eksempel bedriftens egen app | Nei | Ja | Ikke aktuelt |
| [Øktlengde](/docs/self-hosted/session-length): hvor lenge folk forblir pålogget, og hvor lenge uten å bruke OneUptime | Nei | Ja | Ikke aktuelt |
| [Hjelp og støtte](/docs/self-hosted/help-and-support): pek støtte-e-post, chat, hjelpelenker, tilbakemeldinger, mobilapp-meldinger og påloggingsmeldinger mot ditt eget team | Nei | Ja | Ikke aktuelt |
| Kapasitetsvisning for ClickHouse, kapasitetsvarsler og automatisk opprydding av disken | Ja | Ja | Ikke aktuelt |
| OneUptime-tilstand: hva som krever oppmerksomhet, kapasitet med e-postvarsler, varsler om driftsavbrudd og helseloggen | Ja | Ja | Ikke aktuelt |
| Migreringsstatus, støttepakke, diagnoselogger, globale sonder, låsventing i PostgreSQL, hvorfor bakgrunnsjobber feilet, hva som krevde oppmerksomhet og når, og hva som ble endret på serveren, i Admin-dashbordet | Ja | Ja | Ikke aktuelt |
| Administrasjon av Enterprise-lisens, plasser og instanser | Nei | Ja | Ikke aktuelt |

Enkel pålogging omfatter "Require SSO to sign in" for prosjekter, private statussider og hele instansen, i begge utgavene.

Alle utgaver har prosjektets standardoppbevaring av telemetri under **Prosjektinnstillinger > Telemetri og APM > Dataoppbevaring**. Overstyringer av oppbevaring er det Enterprise Edition legger til i tillegg.

På OneUptime Cloud kan en betalt funksjon alltid slås av, på ethvert abonnement. En overstyring av oppbevaring som en prøveperiode (eller et bytte til et lavere abonnement) lot stå igjen, gjelder fortsatt for ny telemetri, så under abonnementet Scale viser oppbevaringssidene den under oppgraderingskortet med knappen **Fjern overstyring**. Fjerning fungerer på alle abonnementer; å angi en på nytt krever abonnementet Scale. Telemetri som allerede er lagret, beholder oppbevaringen den ble lagret med. På samme måte viser **Prosjektinnstillinger > Sikkerhet > SSO** bryteren **Krev SSO for å logge på** under oppgraderingskortet sitt så lenge prosjektet fortsatt krever SSO, slik at den kan slås av.

Egendefinerte roller, IP-tillatelseslister, tilgangskontroll for statussider og en skjult "Powered by OneUptime"-linje fungerer på samme måte: det en prøveperiode eller et lavere abonnement lot stå igjen, gjelder fortsatt, og innstillingene viser det under oppgraderingskortet med en knapp for å fjerne det.

Rader med "Ikke aktuelt" er funksjoner for administrasjon av instansen. På OneUptime Cloud drifter OneUptime instansen for deg.

## Kjøre Enterprise Edition

Begge utgavene bruker den samme konfigurasjonen, de samme databasene og de samme dataene. Et bytte av utgave endrer imaget du kjører, og ingenting annet. Ingen migrering er nødvendig i noen retning.

:::tabs
@tab Kubernetes
Angi image-typen i `values.yaml`:

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Oppgrader deretter som vanlig:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

Chartet henter da `enterprise-`-varianten av hver image-tag, for eksempel `oneuptime/app:enterprise-release`, eller `enterprise-<version>` når du fester `image.tag`. Angi `image.type: community-edition` (standardverdien) for å kjøre Community Edition.
@tab Docker Compose
Angi `APP_TAG` i `config.env`:

```bash title="config.env"
APP_TAG=enterprise-release
```

Bruk `enterprise-<version>` for å feste en release. Hent deretter imagene og start på nytt:

```bash
npm run update
```

For å gå tilbake til Community Edition angir du `APP_TAG=release` **og** `IS_ENTERPRISE_EDITION=false`. Så lenge `IS_ENTERPRISE_EDITION=true` er angitt, setter `npm run update` `APP_TAG` tilbake til `enterprise-release`, og Community-imaget nekter å starte.
:::

### `IS_ENTERPRISE_EDITION` er foreldet

Imaget du kjører, avgjør utgaven. `IS_ENTERPRISE_EDITION` slår ikke lenger på enterprise-funksjoner og fjernes i en fremtidig release. Du kan la den være uangitt.

Å angi `IS_ENTERPRISE_EDITION=true` på Community-imaget slår **ikke** på enterprise-funksjoner. Appen **nekter i stedet å starte**, slik at en oppgradering som havner på Community-imaget aldri i det stille kan stoppe SCIM-klargjøring (inkludert avregistrering) og revisjonslogging. Feilen forteller deg hva du skal angi: `APP_TAG=enterprise-<version>` for å beholde Enterprise Edition, eller `IS_ENTERPRISE_EDITION=false` for å kjøre Community Edition. Med Helm kan dette ikke skje: chartet utleder variabelen fra `image.type`.

`ONEUPTIME_EDITION=community` får Enterprise-imaget til å kjøre som Community Edition. Det er nyttig for å prøve en nedgradering før du gjennomfører den. Enterprise-imaget angir selv `ONEUPTIME_EDITION=enterprise`; ikke overstyr den med noe annet enn `community`.

## Lisensiering

Filen [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) i roten av repositoriet fastsetter hvilken lisens som dekker hva: alt i mappen `ee/` er under [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), tredjepartskomponenter beholder lisensene eierne deres leverer dem under, og alt annet er under Apache 2.0-lisensen.

En ny installasjon av Enterprise Edition kjører som en **prøveperiode på 14 dager**, regnet fra første gang installasjonen starter Enterprise Edition. Prøveperioden er for evaluering: bruk av Enterprise Edition i produksjon krever et abonnement under OneUptime Enterprise License. Aktiver en lisens før prøveperioden slutter: etter den stopper SCIM, revisjonslogging og overstyringer av oppbevaring, og enterprise-konfigurasjonen blir skrivebeskyttet (se [Når en lisens utløper eller mangler](#når-en-lisens-utløper-eller-mangler)). Kontakt [sales@oneuptime.com](mailto:sales@oneuptime.com) for å få en lisens.

Lisensen administreres på **Admin Dashboard > Innstillinger > Lisens**: Der legger hovedadministratorer den til, oppdaterer og erstatter den, og ingen andre kan endre den. **Utgavemerket**, i toppfeltet i Admin-dashbordet og i bunnteksten i Dashbordet, viser bare status: lisensstatusen og, for hovedadministratorer, bruken av plasser og knappen **Administrer lisens**, som fører til den siden.

OneUptime Enterprise kjøpt på AWS Marketplace, Microsoft Marketplace eller Google Cloud Marketplace trenger ingen lisensnøkkel: abonnementet på markedsplassen er lisensen, og fakturerer hver bruker per time. Se [Skymarkedsplasser](/docs/installation/cloud-marketplaces).

### Siden for lisensen din

Når OneUptime utsteder lisensen din, sender den hver av lisensens kontakter en e-post med en lenke til lisensens side. Der ser du lisensen, brukerne og installasjonene som bruker den, kopierer eller laster ned lisensnøkkelen, oppretter offline lisenstokener og finner trinnene for å ta lisensen i bruk.

Hver lenke er for personen den ble sendt til, og virker i 14 dager. For å få en ny åpner du [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) og skriver inn e-postadressen din: En lenke sendes bare til en kontakt på en lisens. For å legge til eller fjerne en kontakt skriver du til [sales@oneuptime.com](mailto:sales@oneuptime.com).

Før lisensen utløper, skriver OneUptime til kontaktene og til hovedadministratorene for installasjonene som synkroniserer med den: uker i forveien, deretter 14 dager, 7 dager og 1 dag før. Hvis den utløper, får de beskjed samme dag, en uke før fristen slutter og når den slutter. Hver påminnelse sendes én gang. De får også beskjed, høyst én gang i uken, når installasjonene dine har flere brukere enn lisensen tillater, og når lisensen fornyes: En installasjon som er aktivert på nett, henter fornyelsen selv, og en installasjon uten nettverkstilgang trenger et nytt offline lisenstoken.

### Nettbasert aktivering (lisensnøkkel)

:::steps
1. Logg på som hovedadministrator og åpne **Admin Dashboard > Innstillinger > Lisens**.
2. Skriv inn lisensnøkkelen og valider den.
:::

Installasjonen kontrollerer nøkkelen hos OneUptime og lagrer lisensen den mottar. Deretter holder den lisensen oppdatert med en daglig synkronisering. Bruk **Oppdater lisens** på samme side for å hente endringer, for eksempel ekstra plasser eller en fornyelse, med en gang.

Nettbasert aktivering krever utgående HTTPS fra OneUptime-serveren til `https://oneuptime.com`. Hvis serveren bare når internett gjennom et relé, angir du `ENTERPRISE_LICENSE_SERVER_URL` til reléets `https://`-adresse. Reléet må videresende `/api/enterprise-license/` til oneuptime.com.

### Offline aktivering (installasjoner uten nettverkstilgang)

En installasjon uten rute til internett kan bruke et **signert lisenstoken** i stedet for en nøkkel:

:::steps
1. Logg på som hovedadministrator, åpne **Admin Dashboard > Innstillinger > Lisens**, bytt til offline aktivering og noter **instans-ID-en**.
2. Opprett et offline lisenstoken for den instans-ID-en på [siden for lisensen din](#siden-for-lisensen-din), eller be OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)) om et.
3. Lim inn tokenet i tokenfeltet og aktiver det.
:::

Installasjonen verifiserer tokenet selv, mot OneUptimes signeringsnøkler som er bygd inn i releasen din. Den kontakter aldri OneUptime. Et token utstedt for én instans-ID avvises av alle andre installasjoner, og et token utstedt uten instans-ID (slik som tokenet en nettbasert aktivert installasjon mottar) avvises også. For å fornye eller legge til plasser aktiverer du et nytt token før det nåværende utløper.

> [!IMPORTANT]
> **Offline aktivering krever en release som stoler på OneUptimes lisenssigneringsnøkkel.** Hvis releasen din ennå ikke inneholder den nøkkelen, mislykkes aktiveringen med "this build does not trust the key that signed this token". Aktiver i så fall nettbasert, eller oppgrader til en release som inneholder nøkkelen.

### Deklarativ offline lisensiering med GitOps

Installasjoner uten nettverkstilgang som administreres med ArgoCD, Flux, Sealed Secrets eller External Secrets Operator, kan få et signert offline lisenstoken deklarativt i stedet for at det limes inn i Admin Dashboard. OneUptime verifiserer tokenet med nøyaktig de samme kontrollene av Ed25519-signaturen og `instanceId`, lar det gå foran enhver lisens som er lagret i PostgreSQL, og sperrer for manuelle endringer på Innstillinger > Lisens som er i strid med det.

:::tabs
@tab Kubernetes
Opprett en Secret med det signerte tokenet, og vis til den i `values.yaml`-filen din:

```bash
kubectl create secret generic oneuptime-offline-license \
  --namespace oneuptime \
  --from-file=token=./oneuptime-enterprise-license.txt
```

```yaml title="values.yaml"
enterpriseLicense:
  offlineToken:
    existingSecret:
      name: oneuptime-offline-license
      key: token
```

Chartet monterer Secret-en skrivebeskyttet i runtime-podene på `/etc/oneuptime/license/token` og setter `ENTERPRISE_LICENSE_TOKEN_FILE`. OneUptime leser den monterte filen på nytt hvert 60. sekund, så når du oppdaterer Secret-en, byttes eller fornyes lisensen på alle replikaene, uten nedetid og uten at noen pod startes på nytt.
@tab Docker Compose
Monter filen med det signerte tokenet i containeren `app`, og sett `ENTERPRISE_LICENSE_TOKEN_FILE` (anbefales), eller oppgi tokenet med `ENTERPRISE_LICENSE_TOKEN` i `config.env`:

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

Er begge variablene satt, går `ENTERPRISE_LICENSE_TOKEN_FILE` foran `ENTERPRISE_LICENSE_TOKEN`. Kan en angitt fil ikke leses, eller inneholder den et token som er ugyldig, utløpt eller ikke passer, regner OneUptime lisensen som ugyldig, uten å skrive selve tokenet i logger eller HTTP-svar.
:::

### Miljøer utenfor produksjon, failover ved katastrofegjenoppretting og telling av plasser

- Miljøer utenfor produksjon (Dev og Staging): hvert offline token er kryptografisk bundet til `instanceId`-en til én installasjon, så be om et eget offline token for hver Dev- eller Staging-installasjon uten nettverkstilgang. Tokener som er utstedt med det valgfrie miljø-claimet `non-production`, viser et merke på Innstillinger > Lisens om at de ikke er for produksjon.
- Failover ved katastrofegjenoppretting: en installasjons `instanceId` lagres i PostgreSQL, i `GlobalConfig`. Når du gjenoppretter en sikkerhetskopi av PostgreSQL på en ny klynge i stedet for den gamle, beholdes den `instanceId`-en, så produksjonens eksisterende offline token er fortsatt gyldig rett etter gjenopprettingen. En varm standby med sin egen, uavhengige PostgreSQL-database har sin egen `instanceId` og trenger sitt eget offline token til den gjøres til produksjon fra en sikkerhetskopi eller replika av produksjonen. Se [Katastrofegjenoppretting](/docs/installation/disaster-recovery#behold-den-offline-enterprise-lisensen-ved-katastrofegjenoppretting).
- Telling av plasser: hver brukerkonto i OneUptime (`User`) teller som en lisensiert plass. Lesere av private statussider (`StatusPagePrivateUser`) teller aldri som plasser.

### Hva den daglige lisenssynkroniseringen sender

En nettbasert aktivert installasjon sender én rapport til OneUptime om dagen. Den inneholder:

- lisensnøkkelen;
- instans-ID-en (en tilfeldig identifikator som installasjonen genererer) og vertsnavnet installasjonen er konfigurert med (`HOST`);
- OneUptime-versjonen installasjonen kjører;
- antallet brukere på installasjonen;
- en **SHA-256-hash** av hver brukers e-postadresse med små bokstaver. OneUptime bruker hashene til å telle en person med kontoer på flere av installasjonene dine som én plass. Vanlige brukeres e-postadresser sendes aldri i klartekst;
- e-postadressene til installasjonens **hovedadministratorer**, slik at OneUptime kan kontakte deg om fornyelser og plassgrenser.

Svaret inneholder lisensen slik OneUptime kjenner den den dagen: firmanavn, utløpsdato, plassgrense, det samlede antallet brukere på tvers av installasjonene dine og installasjonene som er registrert på lisensen. Andre replikaer av installasjonen fanger opp en endring i løpet av omtrent ett minutt.

Når du aktiverer eller oppdaterer lisensen, sender installasjonen bare lisensnøkkelen, instans-ID-en, vertsnavnet og versjonen.

Ingenting annet sendes. Ingen overvåkingsdata, telemetri, logger eller konfigurasjon forlater installasjonen. Community Edition sender ikke noe av dette, og det gjør heller ikke en offline aktivert installasjon.

### Når en lisens utløper eller mangler

Alle enterprise-funksjoner virker i prøveperioden på 14 dager og i 30 dager etter at en lisens har utløpt (fristen). Utgavemerket varsler før en av dem slutter. Etter det **stopper SCIM, revisjonslogging og overstyringer av oppbevaring** til en lisens aktiveres, akkurat som på Community Edition, og enterprise-konfigurasjonen blir skrivebeskyttet. Enkel pålogging er ikke en enterprise-funksjon: pålogging med SAML og OIDC, global SSO og "Require SSO to sign in" virker likt i alle lisenstilstander.

```mermaid title="Slik går en lisens mellom tilstander"
stateDiagram-v2
    state "Prøveperiode" as Trial
    state "Gyldig lisens" as Valid
    state "Frist" as Grace
    state "Utløpt" as Lapsed
    [*] --> Trial: første oppstart
    Trial --> Valid: lisens aktivert
    Trial --> Lapsed: prøveperioden slutter
    Valid --> Grace: lisensen utløper
    Grace --> Valid: lisens fornyet
    Grace --> Lapsed: fristen slutter
    Lapsed --> Valid: lisens aktivert
```

| Tilstand | Hva som skjer |
| --- | --- |
| **Gyldig lisens** | Alle enterprise-funksjoner virker. Nye brukere kan ikke legges til utover det lisensierte antallet plasser. Eksisterende brukere fjernes aldri. |
| **Prøveperiode eller frist** (de første 14 dagene av en installasjon uten lisens, eller 30 dager etter at en lisens har utløpt), eller en installasjon med en lisens der utløpet aldri ble registrert | Alle enterprise-funksjoner virker, og utgavemerket viser en advarsel. I fristen etter et utløp gjelder plassgrensen fortsatt. En installasjon med en lisens uten registrert utløp kjører den samme prøveperioden på 14 dager som en installasjon uten lisens, og plassgrensen håndheves ikke, fordi lisensoppføringen den har, allerede er ufullstendig. |
| **Etter prøveperioden eller fristen** (utløpt, manglende eller ugyldig lisens, eller en lisens som ikke omfatter funksjonen) | SCIM-klargjøring, revisjonslogging og overstyringer av oppbevaring **stopper** (se nedenfor). Enterprise-konfigurasjonen blir **skrivebeskyttet**: du kan se og slette den, men ikke opprette eller endre den. Én endring virker alltid, slik at du kan reagere på en hendelse: å bytte ut et SCIM-bærertoken. SCIM-innstillingssidene tilbyr den mens alt annet er skrivebeskyttet: **Tilbakestill bærertoken** på en SCIM-konfigurasjon, som viser det nye tokenet én gang. Via API-et sender du `bearerToken` alene (minst 32 tegn). Revisjonslogging kan ikke slås på eller utvides. Enterprise-dashbordene under OneUptime-tilstand og Spørringskonsoll er låst. Plassgrensen håndheves ikke lenger. |

Hva som stopper når en lisens utløper:

- **SCIM-klargjøringen stopper.** SCIM-forespørslene fra identitetsleverandøren din avvises, inkludert avregistrering, og SCIM-teamlåser oppheves, slik at team som styres av SCIM-push-grupper, kan redigeres for hånd.
- **Revisjonsloggingen slutter å registrere.** Revisjonslogger som er registrert så langt, beholdes.
- **Overstyringer av oppbevaring slutter å gjelde.** Ny telemetri beholdes i prosjektets standardoppbevaring. Telemetri som allerede er lagret, beholder oppbevaringen den ble skrevet med. Du kan fortsatt fjerne en overstyring via API-et, men ikke angi en.
- **Statussider viser Powered by OneUptime igjen.** En side som skjuler linjen, viser den til en lisens aktiveres. Innstillingen beholdes.
- **Planlagte sikkerhetskopier og gjenopprettingsøvelser stopper.** Ingen ny sikkerhetskopi lages. Sikkerhetskopier som allerede er laget, blir værende på målet sitt, og du kan fortsatt gjenopprette og slette dem.
- **Egendefinerte kanaler stopper.** Ingen vaktvarslinger eller andre varslinger sendes til en egendefinert kanal, og ingen tilbys i vaktregler. Kanalene og reglene som bruker dem, beholdes, og du kan fortsatt slette en kanal.
- **Helsevarslene for PostgreSQL og Valkey stopper.** De sendes ikke lenger på e-post til hovedadministratorene. Enterprise-dashbordene under OneUptime-tilstand og Spørringskonsoll er låst.
- **Hjelp og støtte går tilbake til OneUptimes standardinnstillinger.** Hver lenke og melding viser OneUptimes standard inntil en lisens aktiveres. De lagrede innstillingene dine beholdes.

Hva som **ikke** stopper:

- **Enkel pålogging.** Pålogging med SAML og OIDC for prosjekter, private statussider, hele instansen (global SSO) og mobilappene, og "Require SSO to sign in", er en del av alle utgaver. En utløpt lisens endrer ingenting av dette, og konfigurasjonen for enkel pålogging kan fortsatt redigeres.
- **Kjerneovervåkingen påvirkes aldri**: monitorer, varsler, hendelser, vakt, statussider og telemetri fortsetter alle å virke. Vaktvarslinger sendes fortsatt på e-post, SMS, telefon, push-varsling og chat.
- **Hovedadministratorer kan alltid logge på med passordet sitt.**
- **Egendefinerte roller, IP-tillatelseslister og tilgangskontroll for statussider gjelder fortsatt.** Du kan fjerne dem, men ikke opprette eller endre dem.
- **Øktlengder gjelder fortsatt.** Du kan fjerne dem, men ikke angi eller endre dem.
- **Ingenting slettes.** SCIM-konfigurasjon, revisjonslogger og overstyringer av oppbevaring forblir som de er.

**Alt fortsetter igjen så snart en lisens aktiveres**, uten omstart: SCIM-klargjøring, revisjonslogging og overstyringer av oppbevaring kommer tilbake med konfigurasjonen du har. OneUptime slår dem bare av når det vet at lisensen har utløpt. Så lenge det ikke kan lese lisenstilstanden, for eksempel et øyeblikk mens serveren starter, forblir SCIM, revisjonslogging og overstyringer av oppbevaring på.

> [!WARNING]
> **Hvis identitetsleverandøren din avregistrerer brukere via SCIM, må du aktivere en lisens før prøveperioden eller fristen slutter.** Etter det avregistrerer SCIM ikke lenger personene du fjerner hos identitetsleverandøren: OneUptime-kontoene deres blir værende, og med mindre "Require SSO to sign in" gjelder for dem, kan alle som fortsatt når innboksen til en slik konto, angi et passord og logge på. Hvis du lar lisensen utløpe, må du fjerne disse brukerne i OneUptime selv.

## Bytte fra Enterprise til Community

Konfigurasjonen din blir værende i databasen. Et bytte tilbake til Enterprise-imaget gjenoppretter alt slik det var, så lenge installasjonen har en gyldig lisens eller fortsatt er i prøveperioden eller fristen. Enkel pålogging endres ikke: pålogging med SAML og OIDC, global SSO og "Require SSO to sign in" virker likt på begge imagene. På Community-imaget:

- **SCIM stopper.** Klargjøringsendepunktene finnes ikke lenger, så SCIM-kall fra IdP-en mislykkes. Det gjelder også SCIM-avregistrering.
- **SCIM-teamlåser oppheves**, slik at team som ble styrt av SCIM-push-grupper, kan redigeres for hånd. Ved oppstart logger serveren hvilke prosjekter som fikk SCIM-teamlåsene opphevet.
- **Revisjonsloggingen stopper.** Revisjonslogger som er registrert så langt, beholdes, men revisjonsloggsidene viser en oppfordring til å oppgradere.
- **Overstyringer av oppbevaring slutter å gjelde.** Ny telemetri beholdes i prosjektets standardoppbevaring, og oppbevaringskortene under **Prosjektinnstillinger > Telemetri og APM > Dataoppbevaring** og på innstillingssiden for hver tjeneste og hver ressurs viser en oppfordring til å oppgradere. Overstyringene blir værende i databasen og gjelder igjen når du bytter tilbake.
- **Statussider viser Powered by OneUptime igjen.** Innstillingen blir værende i databasen og skjuler linjen igjen når du bytter tilbake.
- **Egendefinerte roller, IP-tillatelseslister og tilgangskontroll for statussider gjelder fortsatt.** Innstillingene deres viser en oppfordring til å oppgradere, med det som fortsatt er angitt og en knapp for å fjerne det.
- **Øktlengder slutter å gjelde.** Hver pålogging varer som i Community Edition. Lengdene blir liggende i databasen og gjelder igjen når du bytter tilbake.
- **Hjelp og støtte går tilbake til OneUptimes standardinnstillinger.** De lagrede innstillingene dine blir værende i databasen og gjelder igjen når du bytter tilbake.
- **Enterprise-innstillingssider viser en oppfordring til å oppgradere.** Via API-et kan du fortsatt lese og slette enterprise-konfigurasjon og tilbakestille et SCIM-bærertoken, men ikke opprette eller endre noe annet. Revisjonslogging kan ikke slås på.
- **Enterprise-dashbordene under OneUptime-tilstand, Spørringskonsoll og helsevarslene for PostgreSQL og Valkey stopper.** Kapasitetsovervåking og opprydding for ClickHouse, migreringsstatus og støttepakken fortsetter å virke.

> [!CAUTION]
> **Før du bytter en installasjon der identitetsleverandøren avregistrerer brukere via SCIM, over til Community-imaget, bør du gå gjennom hvem som har tilgang.** Uten SCIM beholder personene du fjerner hos identitetsleverandøren, OneUptime-kontoene sine, og med mindre "Require SSO to sign in" gjelder for dem, kan alle som fortsatt når innboksen til en slik konto, angi et passord og logge på. Fjern disse brukerne først.

## Feilsøking

:::details Appen nekter å starte etter en oppgradering
`IS_ENTERPRISE_EDITION=true` er angitt på Community-imaget. Angi `APP_TAG=enterprise-<version>` for å beholde Enterprise Edition, eller `IS_ENTERPRISE_EDITION=false` for å kjøre Community Edition, og kjør deretter `npm run update` på nytt.
:::

:::details Offline aktivering mislykkes med "this build does not trust the key that signed this token"
Releasen din ble bygd før den stolte på OneUptimes lisenssigneringsnøkkel. Aktiver nettbasert, eller oppgrader til en release som inneholder nøkkelen.
:::

:::details SCIM-forespørslene fra identitetsleverandøren din avvises
På Enterprise-imaget har lisensen utløpt: aktiver en, så fortsetter klargjøringen uten omstart. På Community-imaget finnes ikke SCIM-endepunktene i det hele tatt.
:::

## Neste steg

:::cards
- [Oppgradering](/docs/installation/upgrading): Bytt til en ny release, og mellom utgavenes images.
- [SSO](/docs/identity/sso): Enkel pålogging, i alle utgaver.
- [Global SSO](/docs/identity/global-sso): Én identitetsleverandør for hele instansen.
- [SCIM](/docs/identity/scim): Klargjør brukere og team fra identitetsleverandøren din.
:::
