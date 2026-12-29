# Matrix

Verbind OneUptime met elke Matrix-homeserver (Synapse, Dendrite, Conduit) en soevereine Matrix-omgevingen zoals Element, Tchap en BwMessenger. Plaats incidenten, waarschuwingen, episodes, gepland onderhoud, monitoren, SLO's en updates van de bereikbaarheidsdienst in Matrix-kamers, maak automatisch privé-crisiskamers voor incidenten aan, nodig teamleden uit en handel rechtstreeks vanuit Matrix op incidenten met botcommando's of reacties.

:::cards
- [Matrix verbinden](#matrix-verbinden): Maak een botaccount aan op je homeserver en verbind het project.
- [Eigen account verbinden](#je-eigen-matrix-account-verbinden): Koppel je Matrix-gebruikers-ID om botcommando's op eigen naam uit te voeren.
- [Meldingsregels](#meldingsregels): Plaats in bestaande kamers of maak per incident een eigen kamer aan.
- [Botcommando's en Appservice](#botcommandos-en-appservice): Configureer Synapse of Dendrite voor `!ack`, `!resolve`, `!note` en emoji-reacties.
- [Netwerk, interne CA en E2EE](#netwerk-interne-ca-en-e2ee): Zelfgehost netwerk, aangepaste CA-vertrouwensrelatie en advies over kamerversleuteling.
:::

## Hoe het werkt

```mermaid title="Van een gebeurtenis in OneUptime naar een Matrix-kamer"
flowchart TB
    event["Een incident, waarschuwing of gebeurtenis<br/>wordt aangemaakt of verandert"] --> rules{"Meldingsregels<br/>waarvan de voorwaarden kloppen"}
    rules -->|"Een kamer aanmaken<br/>voor elk"| own["Een privé-incidentkamer<br/>met uitgenodigde teamleden"]
    rules -->|"In bestaande kamers plaatsen"| existing["Je bestaande Matrix-kamers"]
    own --> message["Opgemaakt bericht via<br/>/_matrix/client/v3"]
    existing --> message
    message -->|"Teamlid antwoordt met !ack,<br/>!resolve, !note of reageert"| change["Appservice stuurt gebeurtenis<br/>naar OneUptime als die gebruiker"]
```

Twee verbindingen maken dit mogelijk:

- **De projectverbinding**, eenmalig ingesteld: een toegewijd Matrix-botaccount (bijv. `@oneuptime-bot:matrix.internal.gov`) waarvan het toegangstoken in rust versleuteld op de OneUptime-server wordt opgeslagen. De bot plaatst berichten, maakt crisiskamers aan en nodigt teamleden uit via de standaard Client-Server API van Matrix (`/_matrix/client/v3`).
- **De persoonlijke verbinding**: elk teamlid koppelt zijn eigen Matrix-gebruikers-ID (`@alice:matrix.internal.gov`) via een eenmalige verificatielink per direct bericht. Inkomende opdrachten en reacties draaien met de eigen projectrechten van dat teamlid in OneUptime.

## Voordat je begint

- **Een rol die het project mag verbinden:** **Projecteigenaar**, **Projectbeheerder** of **Projectlid**. Loskoppelen vereist **Projecteigenaar** of **Projectbeheerder**.
- **Een Matrix-homeserver** (Synapse, Dendrite, Conduit of een beheerde Element-, Tchap- of BwMessenger-server) waar je een toegewijd botaccount kunt aanmaken en het toegangstoken ervan kunt verkrijgen.
- **Onversleutelde incidentkamers** (aanbevolen voor incidentkamers die door de bot worden aangestuurd) of een lokale versleutelingsproxy zoals Pantalaimon als het beleid van je homeserver E2EE in elke kamer verplicht stelt.

OneUptime communiceert rechtstreeks met je Matrix-homeserver, zonder externe cloudrelays of afhankelijkheden van derden.

## Matrix verbinden

:::steps
### Een toegewijd botaccount aanmaken op je homeserver

Registreer een toegewijde botgebruiker op je Matrix-homeserver (bijv. `@oneuptime-bot:matrix.internal.gov`) en maak er een langlopend toegangstoken voor aan. Hergebruik geen persoonlijk account van een echte persoon.

### De bot uitnodigen voor bestaande kamers

Nodig de botgebruiker uit in elke bestaande Matrix-kamer waarin OneUptime moet plaatsen. Bij kamers die OneUptime automatisch per incident of waarschuwing aanmaakt, is de bot al de maker van de kamer en blijft hij in de kamer.

### Testen en verbinden in OneUptime

Open **Projectinstellingen** > **Werkruimte** > **Matrix**. Klik op **Verbinding testen** om je homeserver-URL (zoals `https://matrix.internal.gov`) en het toegangstoken van de bot te controleren tegen `/_matrix/client/v3/account/whoami`, zonder op te slaan. Klik daarna op **Matrix verbinden**, vul de homeserver-URL en het toegangstoken van de bot in en vouw zo nodig **Meer velden** open om het volgende in te stellen:

- **Standaard kamerzichtbaarheid**: **Privé (alleen op uitnodiging)** (standaard) of **Openbaar** voor automatisch aangemaakte incidentkamers.
- **Webclient-URL**: je web-URL van Element, Tchap of BwMessenger (zoals `https://element.internal.gov`), zodat knoppen **Openen in Matrix** kamers in je eigen client openen in plaats van in `matrix.to`.
- **Appservice HS-token**: het `hs_token` uit je Matrix-Appservice-registratie, als je inkomende botcommando's en emoji-reacties wilt.

Zolang er geen workspace is gekoppeld, bevat de sectie **Werkruimte** van de menu's Incidenten, Waarschuwingen, Gepland onderhoud, Monitoren en Bereikbaarheid **Werkruimte koppelen**, dat ook hierheen leidt.

### Een meldingsregel toevoegen

Ga naar **Incidenten** > **Werkruimte** > **Matrix** (of Waarschuwingen, Monitoren, Bereikbaarheid, Gepland onderhoud, Beveiligingsgebeurtenissen of SLOs) en maak een regel. De sectie **Werkruimte** toont alleen de chatworkspaces die je project heeft gekoppeld, dus **Matrix** verschijnt daar zodra het is gekoppeld. Zie [Meldingsregels](#meldingsregels).
:::

Het bottoken en Appservice-`hs_token` worden uitsluitend versleuteld op de OneUptime-server opgeslagen en nooit naar de browser teruggestuurd.

## Je eigen Matrix-account verbinden

Koppel je Matrix-gebruikers-ID om botcommando's (`!ack`, `!resolve`, `!note`) op eigen naam uit te voeren en OneUptime je te laten uitnodigen voor automatisch aangemaakte incidentkamers:

:::steps
### Verificatielink aanvragen

Open **Gebruikersinstellingen** > **Werkruimte** > **Matrix**, klik op **Verbind je Matrix-account** en vul je volledige Matrix-gebruikers-ID in (bijv. `@alice:matrix.internal.gov`).

### De link openen vanuit je directe berichten in Matrix

OneUptime nodigt je uit in een kamer voor directe berichten en stuurt daar een verificatielink, elke link in een nieuwe kamer. Open die link binnen 15 minuten in dezelfde browser.
:::

Elke verificatielink werkt maar één keer, is gebonden aan de browsersessie die hem heeft aangevraagd en verloopt na 15 minuten. Niemand kan het Matrix-account van iemand anders koppelen zonder zowel de OneUptime-sessie als het Matrix-account in handen te hebben.

## Meldingsregels

Matrix-meldingsregels werken in alle zeven producten onder **Werkruimte** > **Matrix**: **Incidenten** (inclusief incidentepisodes en samenvattingen), **Waarschuwingen** (inclusief waarschuwingsepisodes en samenvattingen), **Gepland onderhoud**, **Monitoren**, **Bereikbaarheid**, **Beveiligingsgebeurtenissen** en **SLOs**. Zie [Meldingsregels](/docs/workspace-connections/slack#meldingsregels) voor alle details over voorwaarden en regels.

- **Bestaande kamers**: vul kamernamen, kameraliassen (`#ops:matrix.internal.gov`) of canonieke kamer-ID's (`!roomid:matrix.internal.gov`) in, gescheiden door komma's.
- **Automatische incidentkamers**: OneUptime maakt per incident, waarschuwing, episode of onderhoudsgebeurtenis een Matrix-kamer aan met de standaard kamerzichtbaarheid van het project (standaard privé, alleen op uitnodiging), nodigt teamleden uit die hun Matrix-account hebben gekoppeld en voegt op de pagina van het record een knop **Openen in Matrix** toe, plus een ledenkaart **Matrix-kamer**.
- **Kameronderwerpen**: een kamer die OneUptime aanmaakt voor een incident, een waarschuwing, een episode of een onderhoudsgebeurtenis, zegt in haar onderwerp hoe het record ervoor staat, en verandert mee, zoals het onderwerp van een Slack-kanaal: zie [Kanaalonderwerpen](/docs/workspace-connections/slack#kanaalonderwerpen). Om het onderwerp aan mensen over te laten, schakelt u **Kanaalonderwerp actueel houden** uit onder **Meer velden** in de stap **Bestemming** van de regel.
- **Lange beschrijvingen**: het bericht dat een record aankondigt, bevat de hele beschrijving ervan. Om lange beschrijvingen uit een kamer te houden, kiest u in de regel **Eerste tekstregels** of **Geen beschrijving** onder **Beschrijving in berichten**: zie [Beschrijvingen in berichten](/docs/workspace-connections/slack#beschrijvingen-in-berichten).
- **Opgemaakte berichten**: OneUptime plaatst elke update met zowel `body` in platte tekst als opgeschoonde `org.matrix.custom.html` in `formatted_body`, en neutraliseert `@room` in geciteerde incidenttitels of -beschrijvingen, zodat niet-vertrouwde tekst nooit een melding naar een hele kamer stuurt.

## Botcommando's en Appservice

Registreer OneUptime als Matrix Application Service (Appservice) in Synapse of Dendrite om teamleden incidenten rechtstreeks vanuit Matrix-kamers te laten bevestigen, oplossen of becommentariëren.

### Ondersteunde opdrachten en reacties

In elke Matrix-kamer die is aangemaakt door of gekoppeld aan een incident, waarschuwing, incidentepisode of waarschuwingsepisode:

| Actie in Matrix | Effect in OneUptime |
| --- | --- |
| `!ack` of `!acknowledge` | Bevestigt het gekoppelde incident, de waarschuwing of de episode namens de afzender. |
| `!resolve` | Lost het gekoppelde incident, de waarschuwing of de episode op namens de afzender. |
| `!note <message>` | Voegt een interne privénotitie toe aan het gekoppelde incident, de waarschuwing of de episode. |
| `!help` | Plaatst de lijst met ondersteunde opdrachten in de kamer. |
| Reageer met 👀 of 👍 | Bevestigt het gekoppelde incident, de waarschuwing of de episode. |
| Reageer met ✅ | Lost het gekoppelde incident, de waarschuwing of de episode op. |

### Synapse Appservice-registratie

Genereer een willekeurig `as_token` en `hs_token`, sla het registratiebestand op je Synapse-host op en vul hetzelfde `hs_token` in onder **Meer velden** bij **Projectinstellingen** > **Werkruimte** > **Matrix**:

```yaml title="oneuptime-appservice.yaml"
id: oneuptime-matrix
url: "https://<your-oneuptime-host>/api/matrix/appservice/<your-project-id>"
as_token: "<random-64-char-as-token>"
hs_token: "<random-64-char-hs-token>"
sender_localpart: oneuptime-bot
namespaces:
  users: []
  aliases: []
  rooms: []
```

Verwijs naar het bestand in de `homeserver.yaml` van Synapse onder `app_service_config_files` en herlaad Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime controleert het Appservice-`hs_token` bij elke `PUT /_matrix/app/v1/transactions/:txnId`-aanvraag met een vergelijking in constante tijd, ontdubbelt transactie-ID's, negeert gebeurtenissen die de bot zelf heeft verstuurd om lussen te voorkomen en handhaaft de OneUptime-projectrechten die aan de afzender zijn gekoppeld voordat het een incident of waarschuwing wijzigt.

## Netwerk, interne CA en E2EE

- **Privénetwerken en air-gapped omgevingen**: OneUptime verbindt rechtstreeks via HTTPS met je Matrix-homeserver. Stel op zelfgehoste installaties die een RFC 1918-/interne homeserver aanspreken `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in, of voeg de host van je homeserver toe aan `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Interne Enterprise-PKI / eigen CA**: Gebruikt je Matrix-homeserver certificaten die zijn uitgegeven door een interne certificeringsinstantie, configureer dan `ssl.trustedCaBundle` in Helm of `NODE_EXTRA_CA_CERTS` in Docker Compose. De uitgaande Matrix-client van OneUptime vertrouwt je geconfigureerde CA-bundel automatisch. Zie [Air-Gapped Installatie](/docs/installation/air-gapped).
- **End-to-end-versleuteling (E2EE)**: De standaard Client-Server API van Matrix plaatst `m.room.message`-events als platte tekst. Schakel de kamerversleuteling uit in de incidentkamers die voor OneUptime worden aangemaakt, zodat de bot zonder beheer van apparaatsleutels rechtstreeks kan lezen en plaatsen. Vereist je beveiligingsbeleid E2EE in elke kamer (bijv. in strikte Tchap- of BwMessenger-spaces), plaats dan [Pantalaimon](https://github.com/matrix-org/pantalaimon) als E2EE-bewuste reverse proxy tussen OneUptime en je homeserver en laat de **Homeserver-URL** van OneUptime naar Pantalaimon wijzen.

## Probleemoplossing

| Wat je ziet | Wat je kunt doen |
| --- | --- |
| **Verbinding testen** mislukt met `401` / `M_UNKNOWN_TOKEN` | Genereer een nieuw bottoken op je homeserver en verbind opnieuw onder **Projectinstellingen** > **Werkruimte** > **Matrix**. |
| Berichten mislukken met `403` / `M_FORBIDDEN` | Nodig de botgebruiker uit in de Matrix-kamer waarin moet worden geplaatst, of controleer de machtsniveaus van de kamer, zodat de bot `m.room.message`-events mag sturen en gebruikers mag uitnodigen. |
| TLS-certificaatfout bij interne homeserver | Voeg je interne CA-certificaat toe aan `ssl.trustedCaBundle` (Helm) of `NODE_EXTRA_CA_CERTS` (Docker Compose) en herstart OneUptime. |
| Botcommando's (`!ack`, `!resolve`, `!note`) reageren niet | Controleer of de Appservice-`url` en het `hs_token` overeenkomen met **Projectinstellingen** > **Werkruimte** > **Matrix**, zorg dat Synapse OneUptime via HTTPS kan bereiken en ga na of het teamlid zijn Matrix-gebruikers-ID heeft gekoppeld onder **Gebruikersinstellingen** > **Werkruimte** > **Matrix**. |
| Berichten kunnen niet worden ontsleuteld | Incidentkamers waarin de bot rechtstreeks plaatst, moeten onversleuteld zijn, of het verkeer moet via een E2EE-daemon zoals Pantalaimon lopen. |

## Volgende stappen

:::cards
- [Slack](/docs/workspace-connections/slack): Volledige gids voor voorwaarden van meldingsregels voor werkruimtes en voor samenvattingen.
- [Mattermost](/docs/workspace-connections/mattermost): Referentie voor zelfgehoste chatintegratie.
- [Air-Gapped Installatie](/docs/installation/air-gapped): OneUptime offline draaien met interne PKI en privéregistries.
:::
