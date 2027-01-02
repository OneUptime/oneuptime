# Ingestiesleutels

Een ingestiesleutel koppelt uw telemetrie aan uw project. Applicaties, OpenTelemetry Collectors en agents sturen hem mee met elk verzoek, en OneUptime zet hun logboeken, traces en metrieken in het project waar de sleutel bij hoort. Deze pagina laat zien hoe u een sleutel aanmaakt, welk type u kiest en hoe u sleutels veilig houdt. Om een ingestiesleutel van een API-sleutel te onderscheiden, zie [Welke gebruik ik?](/docs/introduction/which-one#ingestiesleutel-of-api-sleutel).

:::cards
- [Een ingestiesleutel aanmaken](#een-ingestiesleutel-aanmaken): Een naam, een type en een geheim om te kopiëren.
- [Server, Browser of Mobiel](#server-browser-of-mobiel): Welk soort sleutel een afzender nodig heeft.
- [Een browsersleutel afschermen](#een-browsersleutel-afschermen): Origins, één servicenaam en een limiet.
- [Een sleutel vervangen, uitschakelen of verwijderen](#een-sleutel-vervangen-uitschakelen-of-verwijderen): Wat u doet als een sleutel uitlekt.
:::

## Hoe een sleutel wordt gecontroleerd

Elk verzoek draagt het geheim van de sleutel, meestal in een `x-oneuptime-token`-header. OneUptime zoekt de sleutel op, controleert of hij nog mag verzenden, en accepteert pas dan de gegevens in het project van de sleutel.

```mermaid title="Wat OneUptime controleert voordat het telemetrie accepteert"
flowchart TB
    request["Een verzoek met<br/>x-oneuptime-token"] --> known{"Bekend, ingeschakeld,<br/>niet verlopen?"}
    known -->|"Ja"| origin{"Toegestane origin,<br/>voor een<br/>browsersleutel?"}
    origin -->|"Ja"| limit{"Onder de limiet?"}
    limit -->|"Ja"| accepted["Geaccepteerd in het<br/>project van de sleutel"]
    known -->|"Nee"| refused["Geweigerd, met een<br/>status die zegt<br/>waarom"]
    origin -->|"Nee"| refused
    limit -->|"Nee"| refused
```

- **De sleutel bepaalt het project.** U stuurt nooit een project-ID mee: gegevens die met een sleutel worden verzonden, komen terecht in het project waar de sleutel bij hoort.
- **Wijzigingen bereiken elke server binnen enkele seconden.** Een sleutel uitschakelen, zijn geheim opnieuw instellen of zijn origins, vervaldatum of limiet wijzigen werkt op elke server binnen enkele seconden.
- **Een sleutel kan eigen budgetten hebben.** Een dagbudget en een snelheid per seconde voor elk signaal, binnen die van zijn project: zie [Ingestiebudgetten](/docs/telemetry/ingestion-budgets).
- **Een serversleutel is een wachtwoord.** Iedereen die hem heeft, kan telemetrie naar uw project sturen. Bewaar hem in de geheimen van uw servers, nooit in versiebeheer, op een webpagina of in een mobiele app.

## Server, Browser of Mobiel

Kies het type op basis van waar de sleutel komt te staan. Het type kan niet meer worden gewijzigd nadat de sleutel is aangemaakt.

| | **Server** | **Browser** | **Mobiel** |
| --- | --- | --- | --- |
| Voor | Applicaties, collectors en agents op machines die u beheert | Webpagina's | Eén iOS-, Android- of React Native-app |
| Verzendt | Elk soort telemetrie, naar elk endpoint | Traces, logboeken, metrieken, Session Replays en [Sentry-gebeurtenissen](/docs/telemetry/compatible-endpoints#sentry-sdks) | De traces, logboeken en metrieken van die app, via OTLP/HTTP, en de Session Replays ervan |
| Een geheim | Ja: bewaar hem op uw servers | Nee: iedereen die de pagina bekijkt, kan hem lezen | Nee: iedereen die de app heeft, kan hem kopiëren |
| Origins | Niet gecontroleerd | Alleen de vermelde origins worden geaccepteerd | Een verzoek vanaf een webpagina wordt geweigerd |
| Verzoeken per minuut | Geen limiet, tenzij u er een instelt | 6.000, tenzij u een andere limiet instelt | 6.000, tenzij u een andere limiet instelt |

Overal elders weigert OneUptime een browsersleutel, zoals via gRPC en MQTT, voor profielen, Syslog, Fluent Bit en Fluentd, en voor het uploaden van source maps, en een mobiele sleutel overal behalve voor OTLP-traces, -logboeken en -metrieken via HTTP en de Session Replays van zijn app. Om een afzender naar een ander type te verplaatsen, maakt u een sleutel van dat type aan, zet u de afzender daarop over en verwijdert u daarna de oude sleutel.

## Voordat u begint

- **Een rol die ingestiesleutels beheert.** Projecteigenaar of Projectbeheerder, of een aangepaste rol met de machtiging Create Ingestion Key. De Telemetry-rollen omvatten geen ingestiesleutels.
- **Op OneUptime Cloud, een betaalmethode.** Telemetrie wordt gefactureerd naar gebruik, dus een project op het Free-abonnement heeft een betaalmethode nodig voordat het een sleutel kan aanmaken. Het dialoogvenster eindigt dan met een stap **Facturering** die de prijzen toont.

## Een ingestiesleutel aanmaken

:::steps
### Ingestiesleutels openen

Ga naar **Projectinstellingen → Telemetrie & APM → Ingestiesleutels**. **Telemetrie & APM** staat in het zijmenu eerst ingeklapt: klik erop om het te openen. De lijst toont per sleutel de kolommen **Naam**, **Type**, **Laatst gebruikt** en **Beschrijving**.

### De sleutel een naam en een type geven

Klik op **Ingestiesleutel aanmaken**. Het dialoogvenster begint met de naam **Serversleutel** en het type **Server**. Kies het **Sleuteltype** en geef de sleutel een naam naar wat hem gaat gebruiken, zoals `checkout-collector`. Een **Beschrijving** staat onder **Meer velden**.

### De origins van een browsersleutel of de app van een mobiele sleutel toevoegen

Een **Browser**-sleutel vraagt om zijn **Toegestane origins** in de volgende stap, **Browserinstellingen**, met zijn **Vastgezette servicenaam** onder **Meer velden**. Zie [Een browsersleutel afschermen](#een-browsersleutel-afschermen). Een **Mobiel**-sleutel vraagt in plaats daarvan op de eerste pagina om zijn **Vastgezette servicenaam**: de `service.name` van de app waarin hij wordt meegeleverd.

### De sleutel aanmaken en het geheim kopiëren

Klik op **Ingestiesleutel aanmaken**. De pagina van de sleutel opent: kopieer de **Geheime sleutel** en geef die aan uw afzenders.
:::

De **Installatiegids** van elk product begint met **Kies een ingestiesleutel**, dat de sleutels toont die die gids kan gebruiken en er ter plekke een aanmaakt. De codefragmenten van de gids bevatten daarna die sleutel.

## Telemetrie met de sleutel verzenden

Afzenders zetten het geheim in een `x-oneuptime-token`-header:

```text
x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY
```

- OpenTelemetry-SDK's lezen hem uit `OTEL_EXPORTER_OTLP_HEADERS`. Zie de [OpenTelemetry-snelstart](/docs/telemetry/open-telemetry#snelstart).
- Via OTLP/gRPC gaat hij in de `x-oneuptime-token`-metadata.
- Een MQTT-apparaat stuurt hem als wachtwoord. Zie [IoT-apparaten](/docs/telemetry/iot-devices).
- OneUptime leest de sleutel ook uit een `x-oneuptime-ingestion-key`- of `x-oneuptime-service-token`-header, die sommige oudere opstellingen sturen.

## Een browsersleutel afschermen

Een browsersleutel staat in uw pagina, waar iedereen hem kan kopiëren. Alles wat hij verzendt, wordt opgeslagen als een browser-RUM-applicatie, nooit als een host, een cluster, een cloudresource, een database of een backend-service: van de resource die een afzender instelt, houdt de sleutel alleen over wat een pagina over zichzelf zegt, zoals de attributen `service.*`, `browser.*` en `user_agent.*` en de labels `oneuptime.label.*`. Ook een log, een span of een datapunt kan niets anders over zichzelf zeggen: een attribuut als `resource.host.name` of `oneuptime.host.id` wordt weggelaten. Deze instellingen beperken wat een kopie kan doen. Wijzig ze op de pagina van de sleutel met **Ingestiesleutel bewerken**.

| Instelling | Wat ze doet |
| --- | --- |
| **Toegestane origins** | De enige origins waarvandaan de sleutel wordt geaccepteerd. Een verzoek vanaf een andere origin, of helemaal zonder `Origin`-header, wordt geweigerd. Een browsersleutel moet er minstens één houden. |
| **Vastgezette servicenaam** | Zet alles wat de sleutel via OTLP/HTTP verzendt onder deze ene applicatie, welke `service.name` de afzender ook instelde. Een kopie van de sleutel kan dan alleen in die applicatie schrijven. Session Replays en productanalysegebeurtenissen worden alleen aangenomen van een recorder waarvan de `appIdentifier` deze naam is. |
| **Limiet voor verzoeken per minuut** | Het maximale aantal verzoeken waarvoor de sleutel elke minuut wordt geaccepteerd, gedeeld door alle bezoekers. Een browsersleutel krijgt 6.000 als u het veld leeg laat. |
| **Verloopt om** | De datum waarna de sleutel wordt geweigerd, zodat een gepubliceerde kopie niet meer werkt. |

Een origin is een schema, een host en een optionele poort: `https://app.example.com` dekt `https://app.example.com:8443` niet. Eén `*.` vooraan dekt elk subdomein, maar niet het domein zelf. React Native Session Replay met een browsersleutel stuurt een exacte `app://`-identiteit, die geen jokerteken toestaat:

```json
[
  "https://app.example.com",
  "https://*.example.com",
  "app://com.example.mobile"
]
```

[Services](/docs/telemetry/services#hoe-een-service-in-de-catalogus-komt) laat zien hoe een vastgelegde naam de service bepaalt. De Runner en de AI-agent van de Kubernetes-agent, en de AI-agents voor infrastructuur, registreren zich niet met een vastgelegde sleutel: geef ze een serversleutel zonder vastgelegde naam.

## Wat een mobiele sleutel beperkt

Een mobiele sleutel wordt in uw app meegeleverd, en iedereen die de app heeft, kan hem kopiëren. Deze grenzen houden elke kopie bij de app waarvoor de sleutel is gemaakt:

- **Hij schrijft alleen als één app.** Alles wat hij verstuurt, wordt onder zijn **Vastgezette servicenaam** als mobiele RUM-applicatie ingedeeld, welke service of host de afzender ook noemt. Een kopie kan niet in uw backend-services, hosts of clusters schrijven.
- **Hij verstuurt alleen de telemetrie van die app.** OTLP-traces, -logboeken en -metrieken via HTTP, en de Session Replays van de app uit zijn React Native-recorder, met de **Vastgezette servicenaam** van de sleutel als `appIdentifier`. Hij wordt geweigerd via gRPC en MQTT, voor Session Replays van een andere app, profielen en source maps, op elk ander endpoint en vanaf elke webpagina.
- **Hij heeft een snelheidslimiet.** 6.000 verzoeken per minuut voor alle kopieën samen, tenzij u zijn **Limiet voor verzoeken per minuut** instelt.
- **U kunt hem stoppen.** Zet **Ingeschakeld** uit, of stel **Verloopt om** in, en elke kopie wordt binnen enkele seconden geweigerd.

Wat hij niet kan voorkomen: wie uw app heeft, kan nog steeds verzonnen traces, logboeken, metrieken en Session Replays voor die ene app versturen, tot de limiet van de sleutel, totdat u de sleutel uitzet of hij verloopt. Vervang de sleutel bij elke release, zodat een oude kopie met zijn versie ophoudt te werken.

## Een sleutel vervangen, uitschakelen of verwijderen

De pagina van een sleutel toont zijn **Status**, zijn **Geheime sleutel** achter **Klik om te tonen**, en zijn **Laatst gebruikt op**: de laatste keer dat OneUptime gegevens accepteerde die ermee waren verzonden.

| Om | Doe dit | Wat afzenders zien |
| --- | --- | --- |
| Een sleutel direct te stoppen, en dat later terug te draaien | Klik op **Ingestiesleutel bewerken**, open **Toegang en limieten** en zet **Ingeschakeld** uit. De status toont **Uitgeschakeld — telemetrie geweigerd**. | `422` totdat u hem weer aanzet. Een Session Replay-recorder krijgt `403` en stopt |
| Een uitgelekt geheim te vervangen | Klik op **Geheime sleutel opnieuw instellen** en bevestig. De sleutel houdt zijn instellingen en krijgt een nieuw geheim. | `401` totdat ze het nieuwe geheim sturen |
| Een sleutel voorgoed te stoppen | Klik op **Ingestiesleutel verwijderen** onderaan zijn pagina. | `401` |

Om een geheim te wisselen zonder gegevens te verliezen, maakt u een tweede sleutel aan, zet u uw afzenders daarop over en verwijdert u de oude sleutel zodra zijn **Laatst gebruikt op** niet meer verandert. **Laatst gebruikt op** wordt om de paar minuten bijgewerkt, niet bij elk verzoek.

## Problemen oplossen

Een geweigerd verzoek krijgt een status en een zin die zegt waarom.

De pagina van de sleutel houdt ook de telling bij: **Geweigerde telemetrie** toont wat de afgelopen 30 dagen van de sleutel is geweigerd, waarom, op welk endpoint, hoeveel verzoeken en wanneer. Een ontbrekende of verkeerd getypte sleutel hoort bij geen enkel project, dus niets telt hem.

| Antwoord | Wat het betekent |
| --- | --- |
| `401` met `Missing ingestion token` | Het verzoek heeft geen sleutel. Stuur hem mee in `x-oneuptime-token`. |
| `401` met `Invalid ingestion token` | Geen enkele sleutel heeft dit geheim: het is verkeerd getypt, opnieuw ingesteld of verwijderd. |
| `401` met `This telemetry ingestion key expired.` | Zijn **Verloopt om** is verstreken. Stel een latere datum in, of gebruik een andere sleutel. |
| `402` met `Add a payment method` | Op OneUptime Cloud staat het project op het Free-abonnement en heeft het nog geen betaalmethode. |
| `422` met `This telemetry ingestion key has been disabled.` | Iemand heeft **Ingeschakeld** uitgezet. |
| `422` met `A browser ingestion key cannot be used for` | Een browsersleutel bereikte een endpoint dat alleen serversleutels accepteert. |
| `422` met `did not send an Origin header` | Een browsersleutel werd van buiten een browser verzonden. Gebruik een mobiele sleutel in een mobiele app, en een serversleutel overal elders. |
| `422` met `A mobile ingestion key cannot be used for` | Een mobiele sleutel bereikte een ander endpoint dan OTLP-traces, -logboeken en -metrieken via HTTP en Session Replay, zoals gRPC of profielen. |
| `403` met `A mobile ingestion key can send session replays only` | Een mobiele sleutel verstuurde de opname van een webpagina, of die van een andere app. Geef de React Native-recorder de **Vastgezette servicenaam** van de sleutel als `appIdentifier`. |
| `403` met `This browser ingestion key can send session replays and product analytics events only` | Een browsersleutel met een **Vastgezette servicenaam** werd gebruikt om een andere applicatie op te nemen. Geef de recorder die naam als `appIdentifier`, of verstuur met een sleutel van de applicatie die hij opneemt. |
| `422` met `A mobile ingestion key cannot be used from a web page` | Een mobiele sleutel werd vanuit een browser verzonden. Gebruik op een webpagina een browsersleutel. |
| `422` met `is not allowed for this browser ingestion key` | De origin van de pagina staat niet in **Toegestane origins**. |
| `422` met `is pinned to a single service` | Een sleutel met een **Vastgezette servicenaam** werd gebruikt om een agent te registreren. Gebruik een serversleutel zonder vastgelegde naam. |
| `429` met `Too many telemetry requests for this ingestion key` | De sleutel bereikte zijn **Limiet voor verzoeken per minuut**. Exporters proberen het opnieuw na de `Retry-After`-tijd. |

Een Session Replay-recorder krijgt `403` waar deze tabel `422` noemt, voor opnamen en voor productanalysegebeurtenissen, en stopt. Voor de andere antwoorden die een OTLP-exporter kan krijgen, zie [Antwoorden](/docs/telemetry/open-telemetry#antwoorden).

:::details Er komen nog gegevens binnen nadat ik de sleutel uitzette
Elke OneUptime-server controleert minstens eens per seconde of een sleutel is gewijzigd, dus een wijziging bereikt ze allemaal binnen enkele seconden en verzoeken daarna worden geweigerd. Zolang een server de cache van OneUptime niet kan bereiken, kan hij hooguit een minuut uitgaan van wat hij over de sleutel wist. Een MQTT-client die met de sleutel verbonden is, wordt binnen een paar seconden afgesloten.
:::

:::details Een browsersleutel werkt op mijn laptop, maar niet in productie
Een origin omvat zijn schema en poort. `http://localhost:3000` en `https://app.example.com` zijn verschillende origins: vermeld elke origin waarvandaan de pagina wordt geserveerd.
:::

:::details Last Used At zegt nog steeds Nooit
Er zijn met deze sleutel geen gegevens verzonden sinds OneUptime het gebruik ervan begon bij te houden. Controleer of uw afzenders het geheim van deze sleutel hebben, en of hun verzoeken OneUptime bereiken.
:::

## Volgende stappen

:::cards
- [OpenTelemetry](/docs/telemetry/open-telemetry): Verzend traces, metrieken en logboeken met uw sleutel.
- [Services](/docs/telemetry/services): Bekijk de services waaronder uw telemetrie staat.
- [Gegevensbewaring](/docs/telemetry/data-retention): Bepaal hoe lang de gegevens worden bewaard.
- [Drop-filters en scrub-regels](/docs/telemetry/drop-filters-and-scrub-rules): Verwijder of maskeer gegevens voordat ze worden opgeslagen.
- [Ingestiebudgetten](/docs/telemetry/ingestion-budgets): Begrens hoeveel elke sleutel per dag mag versturen.
:::
