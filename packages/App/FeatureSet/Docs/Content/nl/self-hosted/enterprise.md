# Enterprise Edition

OneUptime wordt gebouwd vanuit één repository en wordt geleverd in twee edities:

- **Community Edition**: het hele platform voor monitoring, incidenten en observability, inclusief single sign-on met SAML en OpenID Connect, open source onder de Apache 2.0-licentie en gratis zelf te hosten op elke schaal.
- **Enterprise Edition**: de Community Edition plus de enterprisemodules in de map [`ee/`](https://github.com/OneUptime/oneuptime/tree/main/ee) van de repository. Die modules voegen SCIM-provisioning toe, plus functies voor governance en instantiebeheer. Ze vallen onder de [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), en productiegebruik vereist een Enterprise-licentie voor uw aantal gebruikers.

De twee edities zijn afzonderlijke containerimages. De Community-image bevat geen code uit `ee/`. OneUptime Cloud draait de Enterprise Edition, en in de cloud bepaalt uw abonnement welke van deze functies u krijgt.

```mermaid title="Eén repository, twee images"
flowchart TB
    Core["Alles buiten ee/<br/>Apache 2.0-licentie"]
    Modules["De modules in ee/<br/>OneUptime Enterprise License"]
    Community["Community-image<br/>APP_TAG=release"]
    Enterprise["Enterprise-image<br/>APP_TAG=enterprise-release"]
    Core --> Community
    Core --> Enterprise
    Modules --> Enterprise
```

> [!NOTE]
> **Single sign-on zit in elke editie.** Aanmelden met SAML en OIDC voor projecten en statuspagina's, globale SSO en "Require SSO to sign in" horen bij de Community Edition, en geen enkele licentiestatus schakelt ze uit.

Deze pagina beschrijft wat elke editie bevat, hoe u de Enterprise Edition draait, hoe licenties werken en wat er gebeurt als u van editie wisselt.

:::cards
- [De edities vergelijken](#wat-elke-editie-bevat): Wat de Enterprise Edition toevoegt.
- [De Enterprise-image draaien](#de-enterprise-edition-draaien): Eén instelling, op Kubernetes of Docker Compose.
- [Een licentie activeren](#licenties): Online met een sleutel, of offline met een ondertekend token.
- [Als een licentie afloopt](#als-een-licentie-verloopt-of-ontbreekt): Wat stopt, wat nooit stopt en hoe het terugkomt.
:::

## Wat elke editie bevat

| Functie | Community | Enterprise | OneUptime Cloud |
| --- | --- | --- | --- |
| Monitoring, alerts, incidenten, piketdienst, statuspagina's, logs, metrics, traces, exceptions, dashboards, workflows, AI-functies, API en Terraform | Ja | Ja | Elk abonnement |
| Aanmelden met wachtwoord, tweefactorauthenticatie, teams, ingebouwde rollen en API-sleutels | Ja | Ja | Elk abonnement |
| [SAML-SSO en OpenID Connect](/docs/identity/sso) voor aanmelden bij projecten | Ja | Ja | Abonnement Scale en hoger |
| SAML-SSO en OpenID Connect voor aanmelden bij privé-statuspagina's | Ja | Ja | Abonnement Scale en hoger |
| [Globale SSO en OIDC (voor de hele instantie)](/docs/identity/global-sso) | Ja | Ja | Niet van toepassing |
| [SCIM-provisioning](/docs/identity/scim) voor projecten en statuspagina's | Nee | Ja | Abonnement Scale en hoger |
| Instellingen voor team-compliance | Nee | Ja | Abonnement Scale en hoger |
| Auditlogboeken | Nee | Ja | Abonnement Enterprise |
| Bewaar-overschrijvingen: bewaartermijn per telemetrietype (logs, traces, metrics, profielen, met regels per logernst en tracestatus) en bewaartermijn per service en per resource | Nee | Ja | Abonnement Scale en hoger |
| Aangepaste rollen: sets machtigingen die u één keer een naam geeft en aan teams en API-sleutels geeft | Nee | Ja | Abonnement Scale en hoger |
| IP-toelatingslijsten voor statuspagina's, openbare dashboards en formulieren | Nee | Ja | Abonnement Scale en hoger |
| Toegangsbeheer voor statuspagina's: hoe lang lezers van een privé-statuspagina aangemeld blijven, en wie zich kan abonneren | Nee | Ja | Abonnement Scale en hoger |
| "Powered by OneUptime" verbergen op statuspagina's | Nee | Ja | Abonnement Scale en hoger |
| Dashboards onder **OneUptime-gezondheid** in het beheer: overzicht van de instantie, achtergrondwachtrijen, PostgreSQL, Valkey, ClickHouse-cluster en telemetrie-inname | Nee | Ja | Niet van toepassing |
| **Queryconsole** van het beheer | Nee | Ja | Niet beschikbaar |
| Health-alerts voor PostgreSQL en Valkey (Redis) | Nee | Ja | Niet van toepassing |
| [Back-ups](/docs/installation/backups) van PostgreSQL en ClickHouse naar uw eigen opslag, volgens een schema, met terugzetten | Nee | Ja | Niet van toepassing |
| [Aangepaste meldingskanalen](/docs/self-hosted/custom-notification-channels): mensen oproepen via uw eigen dienst, zoals de app van uw bedrijf | Nee | Ja | Niet van toepassing |
| [Sessieduur](/docs/self-hosted/session-length): hoe lang mensen aangemeld blijven, en hoe lang zonder OneUptime te gebruiken | Nee | Ja | Niet van toepassing |
| [Hulp en ondersteuning](/docs/self-hosted/help-and-support): richt ondersteunings-e-mail, chat, hulplinks, feedback, meldingen voor de mobiele app en aanmeldberichten op uw eigen team | Nee | Ja | Niet van toepassing |
| Capaciteitsweergave van ClickHouse, capaciteitsalerts en automatisch opschonen van de schijf | Ja | Ja | Niet van toepassing |
| OneUptime-gezondheid: wat aandacht vraagt, capaciteit met e-mailalerts, storingsmeldingen en het gezondheidslogboek | Ja | Ja | Niet van toepassing |
| Migratiestatus, ondersteuningspakket, diagnoselogboeken, globale sondes, wachten op PostgreSQL-locks, waarom achtergrondtaken mislukten, wat wanneer aandacht vroeg, en wat er op de server is veranderd, in het Admin Dashboard | Ja | Ja | Niet van toepassing |
| Beheer van de Enterprise-licentie, de plaatsen en de instanties | Nee | Ja | Niet van toepassing |

Single sign-on omvat "Require SSO to sign in" voor projecten, privé-statuspagina's en de hele instantie, in beide edities.

Elke editie heeft de standaardbewaartermijn van het project voor telemetrie, op **Projectinstellingen > Telemetrie & APM > Gegevensbewaring**. Bewaar-overschrijvingen zijn wat de Enterprise Edition daarbovenop toevoegt.

Op OneUptime Cloud kan een betaalde functie altijd worden uitgeschakeld, in elk abonnement. Een bewaar-overschrijving die een proefperiode (of een overstap naar een lager abonnement) heeft laten staan, blijft gelden voor nieuwe telemetrie, dus onder het abonnement Scale tonen de bewaarpagina's haar onder de upgradekaart met een knop **Overschrijving verwijderen**. Verwijderen werkt in elk abonnement; er opnieuw een instellen vereist het abonnement Scale. Telemetrie die al is opgeslagen, houdt de bewaartermijn waarmee ze is opgeslagen. Op dezelfde manier toont **Projectinstellingen > Beveiliging > SSO** de schakelaar **SSO vereisen om aan te melden** onder zijn upgradekaart zolang het project nog SSO vereist, zodat hij kan worden uitgezet.

Aangepaste rollen, IP-toelatingslijsten, toegangsbeheer voor statuspagina's en een verborgen regel "Powered by OneUptime" werken op dezelfde manier: wat een proefperiode of een lager abonnement heeft laten staan, blijft gelden, en de instellingen tonen het onder de upgradekaart met een knop om het te verwijderen.

Rijen met "Niet van toepassing" zijn functies voor instantiebeheer. Op OneUptime Cloud beheert OneUptime de instantie voor u.

## De Enterprise Edition draaien

Beide edities gebruiken dezelfde configuratie, dezelfde databases en dezelfde gegevens. Van editie wisselen verandert de image die u draait, en verder niets. In geen van beide richtingen is een migratie nodig.

:::tabs
@tab Kubernetes
Stel het imagetype in uw `values.yaml` in:

```yaml title="values.yaml"
image:
  type: enterprise-edition
```

Upgrade daarna zoals gewoonlijk:

```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```

De chart haalt dan de `enterprise-`-variant van elke imagetag op, bijvoorbeeld `oneuptime/app:enterprise-release`, of `enterprise-<version>` als u `image.tag` vastzet. Stel `image.type: community-edition` (de standaard) in om de Community Edition te draaien.
@tab Docker Compose
Stel `APP_TAG` in uw `config.env` in:

```bash title="config.env"
APP_TAG=enterprise-release
```

Gebruik `enterprise-<version>` om een release vast te zetten. Haal daarna de images op en herstart:

```bash
npm run update
```

Om terug te gaan naar de Community Edition stelt u `APP_TAG=release` **en** `IS_ENTERPRISE_EDITION=false` in. Zolang `IS_ENTERPRISE_EDITION=true` is ingesteld, zet `npm run update` `APP_TAG` terug op `enterprise-release`, en weigert de Community-image te starten.
:::

### `IS_ENTERPRISE_EDITION` is verouderd

De image die u draait, bepaalt de editie. `IS_ENTERPRISE_EDITION` schakelt geen enterprisefuncties meer in en wordt in een toekomstige release verwijderd. U kunt de variabele ongezet laten.

`IS_ENTERPRISE_EDITION=true` instellen op de Community-image schakelt **geen** enterprisefuncties in. De App **weigert in plaats daarvan te starten**, zodat een upgrade die op de Community-image uitkomt nooit ongemerkt SCIM-provisioning (inclusief deprovisioning) en auditlogging kan stoppen. De fout vertelt u wat u moet instellen: `APP_TAG=enterprise-<version>` om de Enterprise Edition te houden, of `IS_ENTERPRISE_EDITION=false` om de Community Edition te draaien. Met Helm kan dit niet gebeuren: de chart leidt de variabele af van `image.type`.

`ONEUPTIME_EDITION=community` laat de Enterprise-image draaien als de Community Edition. Dat is handig om een downgrade uit te proberen voordat u hem uitvoert. De Enterprise-image stelt `ONEUPTIME_EDITION=enterprise` zelf in; overschrijf die met niets anders dan `community`.

## Licenties

Het bestand [`LICENSE`](https://github.com/OneUptime/oneuptime/blob/main/LICENSE) in de hoofdmap van de repository legt vast welke licentie wat dekt: alles in de map `ee/` valt onder de [OneUptime Enterprise License](https://github.com/OneUptime/oneuptime/blob/main/ee/LICENSE), componenten van derden houden de licenties waaronder hun eigenaars ze leveren, en al het andere valt onder de Apache 2.0-licentie.

Een nieuwe installatie van de Enterprise Edition draait als **proefperiode van 14 dagen**, geteld vanaf de eerste keer dat de installatie de Enterprise Edition start. De proefperiode is bedoeld voor evaluatie: productiegebruik van de Enterprise Edition vereist een abonnement onder de OneUptime Enterprise License. Activeer een licentie voordat de proefperiode afloopt: daarna stoppen SCIM, auditlogging en bewaar-overschrijvingen, en wordt de enterpriseconfiguratie alleen-lezen (zie [Als een licentie verloopt of ontbreekt](#als-een-licentie-verloopt-of-ontbreekt)). Neem voor een licentie contact op met [sales@oneuptime.com](mailto:sales@oneuptime.com).

De licentie wordt beheerd op **Admin Dashboard > Instellingen > Licentie**: daar voegen hoofdbeheerders haar toe, vernieuwen en vervangen ze haar, en niemand anders kan haar wijzigen. Het **editielabel**, in de kop van het Admin-dashboard en in de voettekst van het Dashboard, toont alleen de stand van zaken: de licentiestatus en, voor hoofdbeheerders, het gebruik van plaatsen en een knop **Licentie beheren** die naar die pagina leidt.

OneUptime Enterprise dat via AWS Marketplace, Microsoft Marketplace of Google Cloud Marketplace is gekocht, heeft geen licentiesleutel nodig: het marketplace-abonnement is de licentie en rekent elke gebruiker per uur af. Zie [Cloudmarktplaatsen](/docs/installation/cloud-marketplaces).

### De pagina van uw licentie

Wanneer OneUptime uw licentie uitgeeft, mailt het elke contactpersoon van de licentie een link naar de pagina van de licentie. Daar ziet u de licentie, de gebruikers en de installaties die haar gebruiken, kopieert of downloadt u de licentiesleutel, maakt u offline licentietokens en vindt u de stappen om de licentie toe te passen.

Elke link is voor de persoon naar wie hij is verstuurd en werkt 14 dagen. Voor een nieuwe opent u [oneuptime.com/accounts/enterprise-license](https://oneuptime.com/accounts/enterprise-license) en voert u uw e-mailadres in: een link wordt alleen verstuurd naar een contactpersoon van een licentie. Om een contactpersoon toe te voegen of te verwijderen, schrijft u naar [sales@oneuptime.com](mailto:sales@oneuptime.com).

Voordat de licentie verloopt, mailt OneUptime haar contactpersonen en de hoofdbeheerders van de installaties die ermee synchroniseren: weken van tevoren, daarna 14 dagen, 7 dagen en 1 dag ervoor. Verloopt ze, dan horen ze het op de dag zelf, een week voordat de respijtperiode eindigt en wanneer die eindigt. Elke herinnering wordt één keer verstuurd. Ze horen het ook, hoogstens één keer per week, wanneer uw installaties meer gebruikers hebben dan de licentie toestaat, en wanneer de licentie wordt verlengd: een online geactiveerde installatie neemt de verlenging vanzelf over, een afgeschermde installatie heeft een nieuw offline licentietoken nodig.

### Online activeren (licentiesleutel)

:::steps
1. Meld u aan als hoofdbeheerder en open **Admin Dashboard > Instellingen > Licentie**.
2. Voer uw licentiesleutel in en valideer hem.
:::

De installatie controleert de sleutel bij OneUptime en slaat de licentie op die ze ontvangt. Daarna houdt ze de licentie actueel met een dagelijkse synchronisatie. Gebruik **Licentie vernieuwen** op dezelfde pagina om wijzigingen, zoals extra plaatsen of een verlenging, meteen op te halen.

Online activeren vereist uitgaand HTTPS van de OneUptime-server naar `https://oneuptime.com`. Bereikt de server het internet alleen via een relay, stel dan `ENTERPRISE_LICENSE_SERVER_URL` in op het `https://`-adres van de relay. De relay moet `/api/enterprise-license/` doorsturen naar oneuptime.com.

### Offline activeren (afgeschermde installaties)

Een installatie zonder route naar het internet kan een **ondertekend licentietoken** gebruiken in plaats van een sleutel:

:::steps
1. Meld u aan als hoofdbeheerder, open **Admin Dashboard > Instellingen > Licentie**, schakel over naar offline activeren en noteer de **instantie-ID**.
2. Maak op [de pagina van uw licentie](#de-pagina-van-uw-licentie) een offline licentietoken voor die instantie-ID, of vraag OneUptime ([sales@oneuptime.com](mailto:sales@oneuptime.com)) erom.
3. Plak het token in het tokenveld en activeer het.
:::

De installatie verifieert het token zelf, tegen de ondertekeningssleutels van OneUptime die in uw release zijn ingebouwd. Ze neemt nooit contact op met OneUptime. Een token dat voor een instantie-ID is uitgegeven, wordt door elke andere installatie geweigerd, en een token dat voor geen enkele instantie-ID is uitgegeven (zoals het token dat een online geactiveerde installatie ontvangt), wordt ook geweigerd. Om te verlengen of plaatsen toe te voegen, activeert u een nieuw token voordat het huidige verloopt.

> [!IMPORTANT]
> **Offline activeren vereist een release die de licentie-ondertekeningssleutel van OneUptime vertrouwt.** Bevat uw release die sleutel nog niet, dan mislukt de activering met "this build does not trust the key that signed this token". Activeer in dat geval online, of upgrade naar een release die de sleutel bevat.

### Declaratieve offline licenties met GitOps

Afgeschermde installaties die met ArgoCD, Flux, Sealed Secrets of de External Secrets Operator worden beheerd, kunnen een ondertekend offline licentietoken declaratief aanleveren in plaats van het in het Admin Dashboard te plakken. OneUptime verifieert het token met exact dezelfde controles van de Ed25519-handtekening en de `instanceId`, geeft het voorrang op elke licentie die in PostgreSQL is opgeslagen, en blokkeert handmatige wijzigingen op Instellingen > Licentie die ermee botsen.

:::tabs
@tab Kubernetes
Maak een Secret aan met het ondertekende token en verwijs ernaar in uw `values.yaml`:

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

De chart koppelt het Secret alleen-lezen in de runtime-pods op `/etc/oneuptime/license/token` en stelt `ENTERPRISE_LICENSE_TOKEN_FILE` in. OneUptime leest het gekoppelde bestand elke 60 seconden opnieuw. Werkt u het Secret bij, dan wordt de licentie dus op elke replica vervangen of verlengd, zonder downtime en zonder pods te herstarten.
@tab Docker Compose
Koppel het bestand met het ondertekende token in de container `app` en stel `ENTERPRISE_LICENSE_TOKEN_FILE` in (aanbevolen), of geef het token door met `ENTERPRISE_LICENSE_TOKEN` in `config.env`:

```bash title="config.env"
ENTERPRISE_LICENSE_TOKEN_FILE=/run/secrets/oneuptime_license_token
```

Zijn beide variabelen ingesteld, dan heeft `ENTERPRISE_LICENSE_TOKEN_FILE` voorrang op `ENTERPRISE_LICENSE_TOKEN`. Kan een ingesteld bestand niet worden gelezen, of bevat het een ongeldig, verlopen of niet-passend token, dan behandelt OneUptime de licentie als ongeldig, zonder het token zelf in logs of HTTP-antwoorden te zetten.
:::

### Omgevingen buiten productie, failover bij noodherstel en het tellen van plaatsen

- Omgevingen buiten productie (Dev en Staging): elk offline token is cryptografisch gebonden aan de `instanceId` van één installatie. Vraag daarom voor elke afgeschermde Dev- of Staging-installatie een eigen offline token aan. Tokens die met de optionele omgevingsclaim `non-production` zijn uitgegeven, tonen op Instellingen > Licentie een label dat zegt dat ze niet voor productie zijn.
- Failover bij noodherstel: de `instanceId` van een installatie staat in PostgreSQL, in `GlobalConfig`. Zet u een PostgreSQL-back-up terug op een vervangend cluster, dan blijft die `instanceId` behouden, dus het bestaande offline token van productie blijft direct na het terugzetten geldig. Een warme standby met een eigen, onafhankelijke PostgreSQL-database heeft ook zijn eigen `instanceId`. Hij heeft daarom een eigen offline token nodig, totdat hij vanuit een back-up of replica van productie wordt gepromoveerd. Zie [Noodherstel](/docs/installation/disaster-recovery#de-offline-enterprise-licentie-blijven-gebruiken-bij-noodherstel).
- Plaatsen tellen: elk gebruikersaccount van OneUptime (`User`) telt als een gelicentieerde plaats. Lezers van privéstatuspagina's (`StatusPagePrivateUser`) tellen nooit als plaats.

### Wat de dagelijkse licentiesynchronisatie verstuurt

Een online geactiveerde installatie stuurt OneUptime één keer per dag een rapport. Het bevat:

- de licentiesleutel;
- de instantie-ID (een willekeurige ID die de installatie genereert) en de hostnaam waarmee de installatie is geconfigureerd (`HOST`);
- de OneUptime-versie die de installatie draait;
- het aantal gebruikers van de installatie;
- een **SHA-256-hash** van het e-mailadres van elke gebruiker, in kleine letters. OneUptime gebruikt de hashes om iemand met accounts op meerdere van uw installaties als één plaats te tellen. De e-mailadressen van gewone gebruikers worden nooit onversleuteld verstuurd;
- de e-mailadressen van de **hoofdbeheerders** van de installatie, zodat OneUptime contact met u kan opnemen over verlengingen en limieten voor plaatsen.

Het antwoord bevat de licentie zoals OneUptime die die dag kent: bedrijfsnaam, vervaldatum, limiet voor plaatsen, het gecombineerde aantal gebruikers over uw installaties en de installaties die op de licentie zijn geregistreerd. Andere replica's van de installatie nemen een wijziging binnen ongeveer een minuut over.

Wanneer u de licentie activeert of vernieuwt, stuurt de installatie alleen de licentiesleutel, de instantie-ID, de hostnaam en de versie.

Verder wordt er niets verstuurd. Geen monitoringgegevens, telemetrie, logs of configuratie verlaten de installatie. De Community Edition stuurt hier niets van, en een offline geactiveerde installatie evenmin.

### Als een licentie verloopt of ontbreekt

Elke enterprisefunctie werkt tijdens de proefperiode van 14 dagen en gedurende 30 dagen nadat een licentie is verlopen (de respijtperiode). Het editielabel waarschuwt voordat een van beide eindigt. Daarna **stoppen SCIM, auditlogging en bewaar-overschrijvingen** totdat een licentie wordt geactiveerd, net als op de Community Edition, en wordt de enterpriseconfiguratie alleen-lezen. Single sign-on is geen enterprisefunctie: aanmelden met SAML en OIDC, globale SSO en "Require SSO to sign in" werken in elke licentiestatus hetzelfde.

```mermaid title="Hoe een licentie tussen statussen wisselt"
stateDiagram-v2
    state "Proefperiode" as Trial
    state "Geldige licentie" as Valid
    state "Respijtperiode" as Grace
    state "Verlopen" as Lapsed
    [*] --> Trial: eerste start
    Trial --> Valid: licentie geactiveerd
    Trial --> Lapsed: proefperiode eindigt
    Valid --> Grace: licentie verloopt
    Grace --> Valid: licentie verlengd
    Grace --> Lapsed: respijtperiode eindigt
    Lapsed --> Valid: licentie geactiveerd
```

| Status | Wat er gebeurt |
| --- | --- |
| **Geldige licentie** | Elke enterprisefunctie werkt. Boven het gelicentieerde aantal plaatsen kunnen geen nieuwe gebruikers worden toegevoegd. Bestaande gebruikers worden nooit verwijderd. |
| **Proefperiode of respijtperiode** (de eerste 14 dagen van een installatie zonder licentie, of 30 dagen nadat een licentie is verlopen), of een installatie met een licentie waarvan de vervaldatum nooit is vastgelegd | Elke enterprisefunctie werkt, en het editielabel toont een waarschuwing. Tijdens de respijtperiode na het verlopen blijft de limiet voor plaatsen gelden. Een installatie met een licentie zonder vastgelegde vervaldatum doorloopt dezelfde proefperiode van 14 dagen als een installatie zonder licentie, en de limiet voor plaatsen wordt niet afgedwongen, omdat het licentierecord dat ze bewaart al onvolledig is. |
| **Na de proefperiode of respijtperiode** (verlopen, ontbrekende of ongeldige licentie, of een licentie die de functie niet bevat) | SCIM-provisioning, auditlogging en bewaar-overschrijvingen **stoppen** (zie hieronder). De enterpriseconfiguratie wordt **alleen-lezen**: u kunt haar bekijken en verwijderen, maar niet aanmaken of wijzigen. Eén wijziging werkt altijd, zodat u op een incident kunt reageren: een SCIM-bearertoken vervangen. De SCIM-instellingspagina's bieden haar aan terwijl al het andere alleen-lezen is: **Bearer-token opnieuw instellen** op een SCIM-configuratie, dat het nieuwe token één keer toont. Via de API stuurt u alleen `bearerToken` (minstens 32 tekens). Auditlogging kan niet worden ingeschakeld of uitgebreid. De enterprise-dashboards onder OneUptime-gezondheid en de Queryconsole zijn vergrendeld. De limiet voor plaatsen wordt niet langer afgedwongen. |

Wat stopt als een licentie afloopt:

- **SCIM-provisioning stopt.** De SCIM-verzoeken van uw identiteitsprovider worden geweigerd, inclusief deprovisioning, en SCIM-teamvergrendelingen worden opgeheven, zodat teams die door SCIM-pushgroepen worden beheerd met de hand kunnen worden bewerkt.
- **Auditlogging registreert niets meer.** Auditlogboeken die tot dan toe zijn vastgelegd, blijven bewaard.
- **Bewaar-overschrijvingen gelden niet meer.** Nieuwe telemetrie wordt bewaard volgens de standaardbewaartermijn van het project. Telemetrie die al is opgeslagen, houdt de bewaartermijn waarmee ze is geschreven. Via de API kunt u een overschrijving nog wel wissen, maar niet instellen.
- **Statuspagina's tonen weer Powered by OneUptime.** Een pagina die de regel verbergt, toont hem tot er een licentie is geactiveerd. De instelling blijft bewaard.
- **Geplande back-ups en hersteloefeningen stoppen.** Er wordt geen nieuwe back-up gemaakt. Back-ups die al zijn gemaakt, blijven op hun bestemming, en u kunt ze nog steeds terugzetten en verwijderen.
- **Aangepaste kanalen stoppen.** Er wordt geen oproep of melding naar een aangepast kanaal gestuurd, en in bereikbaarheidsregels wordt er geen aangeboden. De kanalen en de regels die ze gebruiken, blijven bewaard, en u kunt een kanaal nog steeds verwijderen.
- **De gezondheidswaarschuwingen voor PostgreSQL en Valkey stoppen.** Ze worden niet meer naar de hoofdbeheerders gemaild. De enterprise-dashboards onder OneUptime-gezondheid en de Queryconsole zijn vergrendeld.
- **Hulp en ondersteuning keert terug naar de standaardwaarden van OneUptime.** Elke link en elk bericht toont de standaardwaarde van OneUptime totdat een licentie is geactiveerd. Uw opgeslagen instellingen blijven bewaard.

Wat **niet** stopt:

- **Single sign-on.** Aanmelden met SAML en OIDC voor projecten, privé-statuspagina's, de hele instantie (globale SSO) en de mobiele apps, en "Require SSO to sign in", horen bij elke editie. Een verlopen licentie verandert daar niets aan, en de configuratie van single sign-on blijft bewerkbaar.
- **De kernmonitoring wordt nooit geraakt**: monitoren, alerts, incidenten, piketdienst, statuspagina's en telemetrie blijven allemaal werken. Oproepen gaan nog steeds uit via e-mail, sms, telefoon, pushmelding en chat.
- **Hoofdbeheerders kunnen zich altijd aanmelden met hun wachtwoord.**
- **Aangepaste rollen, IP-toelatingslijsten en toegangsbeheer voor statuspagina's blijven gelden.** U kunt ze verwijderen, maar niet aanmaken of wijzigen.
- **De sessieduur blijft gelden.** U kunt die verwijderen, maar niet instellen of wijzigen.
- **Er wordt niets verwijderd.** SCIM-configuratie, auditlogboeken en bewaar-overschrijvingen blijven zoals ze zijn.

**Alles werkt weer zodra een licentie is geactiveerd**, zonder herstart: SCIM-provisioning, auditlogging en bewaar-overschrijvingen komen terug met de configuratie die u hebt. OneUptime schakelt ze alleen uit als het weet dat de licentie is verlopen. Zolang het de licentiestatus niet kan lezen, bijvoorbeeld een moment terwijl de server start, blijven SCIM, auditlogging en bewaar-overschrijvingen aan.

> [!WARNING]
> **Als uw identiteitsprovider gebruikers via SCIM deprovisioneert, activeer dan een licentie voordat de proefperiode of de respijtperiode eindigt.** Daarna deprovisioneert SCIM de mensen die u bij uw identiteitsprovider verwijdert niet meer: hun OneUptime-accounts blijven bestaan, en tenzij "Require SSO to sign in" voor hen geldt, kan iedereen die de e-mailinbox van zo'n account nog kan bereiken een wachtwoord instellen en zich aanmelden. Laat u de licentie verlopen, verwijder die gebruikers dan zelf in OneUptime.

## Overstappen van Enterprise naar Community

Uw configuratie blijft in de database. Terugwisselen naar de Enterprise-image herstelt alles zoals het was, zolang de installatie een geldige licentie heeft of nog in haar proefperiode of respijtperiode zit. Single sign-on verandert niet: aanmelden met SAML en OIDC, globale SSO en "Require SSO to sign in" werken op beide images hetzelfde. Op de Community-image:

- **SCIM stopt.** De provisioning-endpoints bestaan niet meer, dus SCIM-aanroepen die de IdP doet, mislukken. Dat geldt ook voor SCIM-deprovisioning.
- **SCIM-teamvergrendelingen worden opgeheven**, zodat teams die door SCIM-pushgroepen werden beheerd met de hand kunnen worden bewerkt. Bij het opstarten logt de server bij welke projecten de SCIM-teamvergrendelingen zijn opgeheven.
- **Auditlogging stopt.** Auditlogboeken die tot dan toe zijn vastgelegd, blijven bewaard, maar de pagina's met auditlogboeken tonen een upgradeprompt.
- **Bewaar-overschrijvingen gelden niet meer.** Nieuwe telemetrie wordt bewaard volgens de standaardbewaartermijn van het project, en de bewaarkaarten op **Projectinstellingen > Telemetrie & APM > Gegevensbewaring** en op de instellingenpagina van elke service en elke resource tonen een upgradeprompt. De overschrijvingen blijven in de database en gelden weer als u terugwisselt.
- **Statuspagina's tonen weer Powered by OneUptime.** De instelling blijft in de database en verbergt de regel weer als u terugwisselt.
- **Aangepaste rollen, IP-toelatingslijsten en toegangsbeheer voor statuspagina's blijven gelden.** Hun instellingen tonen een upgradeprompt, met wat nog is ingesteld en een knop om het te verwijderen.
- **De sessieduur geldt niet meer.** Elke aanmelding duurt zo lang als in de Community Edition. De duur blijft in de database staan en geldt weer wanneer u terugschakelt.
- **Hulp en ondersteuning keert terug naar de standaardwaarden van OneUptime.** Uw opgeslagen instellingen blijven in de database staan en gelden weer zodra u terugschakelt.
- **Enterprise-instellingspagina's tonen een upgradeprompt.** Via de API kunt u de enterpriseconfiguratie nog lezen en verwijderen en een SCIM-bearertoken opnieuw instellen, maar niets anders aanmaken of wijzigen. Auditlogging kan niet worden ingeschakeld.
- **De enterprise-dashboards onder OneUptime-gezondheid, de Queryconsole en de gezondheidswaarschuwingen voor PostgreSQL en Valkey stoppen.** Capaciteitsbewaking en opschoning van ClickHouse, de migratiestatus en de supportbundel blijven werken.

> [!CAUTION]
> **Controleer wie toegang heeft voordat u een installatie waarvan de identiteitsprovider gebruikers via SCIM deprovisioneert overzet naar de Community-image.** Zonder SCIM houden de mensen die u bij uw identiteitsprovider verwijdert hun OneUptime-accounts, en tenzij "Require SSO to sign in" voor hen geldt, kan iedereen die de e-mailinbox van zo'n account nog kan bereiken een wachtwoord instellen en zich aanmelden. Verwijder die gebruikers eerst.

## Problemen oplossen

:::details De App weigert te starten na een upgrade
`IS_ENTERPRISE_EDITION=true` is ingesteld op de Community-image. Stel `APP_TAG=enterprise-<version>` in om de Enterprise Edition te houden, of `IS_ENTERPRISE_EDITION=false` om de Community Edition te draaien, en voer daarna `npm run update` opnieuw uit.
:::

:::details Offline activeren mislukt met "this build does not trust the key that signed this token"
Uw release is gebouwd voordat ze de licentie-ondertekeningssleutel van OneUptime vertrouwde. Activeer online, of upgrade naar een release die de sleutel bevat.
:::

:::details De SCIM-verzoeken van uw identiteitsprovider worden geweigerd
Op de Enterprise-image is de licentie verlopen: activeer er een, en de provisioning werkt weer zonder herstart. Op de Community-image bestaan de SCIM-endpoints helemaal niet.
:::

## Volgende stappen

:::cards
- [Upgraden](/docs/installation/upgrading): Overstappen op een nieuwe release, en tussen de images van de edities.
- [SSO](/docs/identity/sso): Single sign-on, in elke editie.
- [Globale SSO](/docs/identity/global-sso): Eén identiteitsprovider voor de hele instantie.
- [SCIM](/docs/identity/scim): Gebruikers en teams aanleveren vanuit uw identiteitsprovider.
:::
