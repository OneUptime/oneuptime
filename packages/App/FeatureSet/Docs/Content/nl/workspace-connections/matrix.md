# Matrix

Verbind OneUptime met elke Matrix-homeserver (Synapse, Dendrite, Conduit) en soevereine Matrix-omgevingen zoals Element, Tchap en BwMessenger. Plaats incidenten, waarschuwingen, episodes, gepland onderhoud, monitors, SLO's en piketupdates in Matrix-kamers, maak automatisch privékamers voor incidenten aan en reageer met botcommando's of reacties.

:::cards
- [Matrix verbinden](#matrix-verbinden): Maak een botaccount aan op je homeserver en verbind het project.
- [Eigen account verbinden](#je-eigen-matrix-account-verbinden): Koppel je Matrix-gebruikers-ID om opdrachten op eigen naam uit te voeren.
- [Meldingsregels](#meldingsregels): Plaats in bestaande kamers of maak per incident een eigen kamer aan.
- [Botcommando's en Appservice](#botcommandos-en-appservice): Configureer Synapse of Dendrite voor `!ack`, `!resolve`, `!note` en reacties.
- [Netwerk, interne CA en E2EE](#netwerk-interne-ca-en-e2ee): Zelfgehost netwerk, aangepaste CA-vertrouwensrelatie en kamerversleuteling.
:::

## Hoe het werkt

```mermaid title="Van een gebeurtenis in OneUptime naar een Matrix-kamer"
flowchart TB
    event["Incident, melding of event<br/>aangemaakt of gewijzigd"] --> rules{"Passende<br/>meldingsregels"}
    rules -->|"Eigen kamer<br/>aanmaken"| own["Privé-incidentkamer<br/>met uitgenodigd team"]
    rules -->|"In bestaande<br/>kamers plaatsen"| existing["Bestaande Matrix-kamers"]
    own --> message["Opgemaakt bericht via<br/>Client-Server API v3"]
    existing --> message
    message -->|"Team stuurt !ack, !resolve,<br/>!note of reageert"| change["Appservice stuurt actie naar<br/>OneUptime namens gebruiker"]
```

Twee verbindingen maken dit mogelijk:

- **De projectverbinding**, eenmalig ingesteld: een toegewijd Matrix-botaccount (bijv. `@oneuptime-bot:matrix.internal.gov`) waarvan het toegangstoken versleuteld op de OneUptime-server wordt opgeslagen. De bot plaatst berichten, maakt kamers aan en nodigt teamleden uit via `/_matrix/client/v3`.
- **De persoonlijke verbinding**: elk teamlid koppelt zijn eigen Matrix-gebruikers-ID (`@alice:matrix.internal.gov`) via een eenmalige verificatielink per direct bericht. Opdrachten en reacties draaien met hun eigen projectrechten.

## Voordat je begint

- **Benodigde rol:** **Project Owner**, **Project Admin** of **Project Member**. Loskoppelen vereist **Project Owner** of **Project Admin**.
- **Een Matrix-homeserver** (Synapse, Dendrite, Conduit of een beheerde Element-, Tchap- of BwMessenger-server) waar je een botaccount en toegangstoken kunt aanmaken.
- **Onversleutelde incidentkamers** (aanbevolen voor botkamers) of een lokale versleutelingsproxy zoals Pantalaimon als je beleid E2EE in elke kamer vereist.

OneUptime communiceert rechtstreeks met je Matrix-homeserver zonder externe cloudrelays.

## Matrix verbinden

:::steps
### Een toegewijd botaccount aanmaken

Registreer een eigen botgebruiker (bijv. `@oneuptime-bot:matrix.internal.gov`) en maak een langlopend toegangstoken aan. Gebruik geen persoonlijk account.

### De bot uitnodigen voor bestaande kamers

Nodig de bot uit in elke bestaande Matrix-kamer waarin OneUptime moet plaatsen. Bij automatisch aangemaakte kamers is de bot al maker en blijft aanwezig.

### Testen en verbinden in OneUptime

Open **Projectinstellingen** > **Werkruimte** > **Matrix**. Klik op **Verbinding testen** om je homeserver-URL (`https://matrix.internal.gov`) en bottoken via `/_matrix/client/v3/account/whoami` zonder op te slaan te testen. Klik daarna op **Matrix verbinden**, vul URL en token in en vouw zo nodig **Meer velden** open:

- **Standaard kamerzichtbaarheid**: **Privé (alleen op uitnodiging)** (standaard) of **Openbaar** voor automatisch aangemaakte incidentkamers.
- **Webclient-URL**: de web-URL van Element, Tchap of BwMessenger (`https://element.internal.gov`) zodat **Openen in Matrix** je eigen client opent in plaats van `matrix.to`.
- **Appservice HS-token**: het `hs_token` uit je Appservice-registratie om inkomende botcommando's en reacties te activeren.

Zolang er geen workspace is gekoppeld, bevat de sectie **Werkruimte** van de menu's Incidenten, Waarschuwingen, Gepland onderhoud, Monitoren en Bereikbaarheid **Werkruimte koppelen**, dat ook hierheen leidt.

### Een meldingsregel toevoegen

Ga naar **Incidenten** > **Werkruimte** > **Matrix** (of Waarschuwingen, Monitors, Piket, Gepland onderhoud, Beveiligingsgebeurtenissen of SLO's) en maak een regel. De sectie **Werkruimte** toont alleen de chatworkspaces die je project heeft gekoppeld, dus **Matrix** verschijnt daar zodra het is gekoppeld. Zie [Meldingsregels](#meldingsregels).
:::

Het bottoken en Appservice-`hs_token` worden uitsluitend versleuteld op de OneUptime-server opgeslagen en nooit aan de browser getoond.

## Je eigen Matrix-account verbinden

Koppel je Matrix-gebruikers-ID om botcommando's (`!ack`, `!resolve`, `!note`) op eigen naam uit te voeren en automatisch te worden uitgenodigd voor incidentkamers:

:::steps
### Verificatielink aanvragen

Open **Gebruikersinstellingen** > **Werkruimte** > **Matrix**, klik op **Verbind je Matrix-account** en vul je volledige Matrix-gebruikers-ID in (`@alice:matrix.internal.gov`).

### De link openen vanuit je directe berichten

OneUptime stuurt een direct bericht met een verificatielink. Open deze binnen 15 minuten in dezelfde browser.
:::

Elke link werkt één keer, is gebonden aan de browsersessie en verloopt na 15 minuten.

## Meldingsregels

Matrix-meldingsregels werken in alle zeven producten onder **Werkruimte** > **Matrix**: **Incidenten**, **Waarschuwingen**, **Gepland onderhoud**, **Monitors**, **Piket**, **Beveiligingsgebeurtenissen** en **SLO's**. Zie [Meldingsregels](/docs/workspace-connections/slack#meldingsregels).

- **Bestaande kamers**: vul kamernamen, aliassen (`#ops:matrix.internal.gov`) of kamer-ID's (`!roomid:matrix.internal.gov`) in, gescheiden door komma's.
- **Automatische incidentkamers**: OneUptime maakt per incident, waarschuwing, episode of onderhoudsgebeurtenis een kamer aan, nodigt gekoppelde leden uit en toont **Openen in Matrix** en de kaart **Matrix-kamer**.
- **Opgemaakte berichten**: OneUptime plaatst platte tekst (`body`) en opgeschoonde `org.matrix.custom.html` (`formatted_body`) en neutraliseert `@room` in geciteerde teksten.

## Botcommando's en Appservice

Registreer OneUptime als Matrix Application Service (Appservice) in Synapse of Dendrite om incidenten rechtstreeks vanuit Matrix te bevestigen, op te lossen of te becommentariëren.

### Ondersteunde opdrachten en reacties

In elke Matrix-kamer die aan een incident, waarschuwing of episode is gekoppeld:

| Actie in Matrix | Effect in OneUptime |
| --- | --- |
| `!ack` / `!acknowledge` | Bevestigt het gekoppelde incident, de waarschuwing of de episode namens de afzender. |
| `!resolve` | Lost het gekoppelde incident, de waarschuwing of de episode op namens de afzender. |
| `!note <message>` | Voegt een interne privénotitie toe aan het gekoppelde item. |
| `!help` | Plaatst de lijst met ondersteunde opdrachten in de kamer. |
| 👀 / 👍 | Bevestigt het gekoppelde incident, de waarschuwing of de episode. |
| ✅ | Lost het gekoppelde incident, de waarschuwing of de episode op. |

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

Verwijs naar het bestand in `homeserver.yaml` onder `app_service_config_files` en herlaad Synapse:

```yaml title="homeserver.yaml"
app_service_config_files:
  - /etc/matrix-synapse/oneuptime-appservice.yaml
```

> [!IMPORTANT]
> OneUptime controleert het `hs_token` in constante tijd bij elke `PUT /_matrix/app/v1/transactions/:txnId`-aanvraag, ontdubbelt transacties, negeert eigen botgebeurtenissen en handhaaft de projectrechten van de gekoppelde gebruiker.

## Netwerk, interne CA en E2EE

- **Privénetwerken en air-gapped omgevingen**: OneUptime verbindt rechtstreeks via HTTPS met je Matrix-homeserver. Stel voor interne RFC-1918-servers `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` in of voeg de host toe aan `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
- **Interne Enterprise-PKI / eigen CA**: Configureer `ssl.trustedCaBundle` in Helm of `NODE_EXTRA_CA_CERTS` in Docker Compose wanneer je homeserver een interne CA gebruikt. Zie [Air-Gapped Installatie](/docs/installation/air-gapped).
- **End-to-end-versleuteling (E2EE)**: De standaard Client-Server API verstuurt onversleutelde `m.room.message`-events. Schakel kamerversleuteling uit voor bot-incidentkamers of plaats [Pantalaimon](https://github.com/matrix-org/pantalaimon) als E2EE-proxy tussen OneUptime en je homeserver.

## Probleemoplossing

| Wat je ziet | Wat je kunt doen |
| --- | --- |
| **Verbinding testen** mislukt met `401` / `M_UNKNOWN_TOKEN` | Genereer een nieuw bottoken op je homeserver en verbind opnieuw onder **Projectinstellingen** > **Werkruimte** > **Matrix**. |
| Berichten mislukken met `403` / `M_FORBIDDEN` | Nodig de bot uit in de kamer en controleer de machtigingen om berichten te sturen en leden uit te nodigen. |
| TLS-certificaatfout bij interne homeserver | Voeg je interne CA-certificaat toe aan `ssl.trustedCaBundle` (Helm) of `NODE_EXTRA_CA_CERTS` (Docker Compose) en herstart OneUptime. |
| Botcommando's (`!ack`, `!resolve`, `!note`) reageren niet | Controleer of Appservice-`url` en `hs_token` overeenkomen, of Synapse OneUptime via HTTPS bereikt en of de gebruiker zijn Matrix-ID heeft gekoppeld in **Gebruikersinstellingen** > **Werkruimte** > **Matrix**. |
| Berichten kunnen niet worden ontsleuteld | Incidentkamers waar de bot direct in plaatst moeten onversleuteld zijn of via een E2EE-proxy zoals Pantalaimon lopen. |

## Volgende stappen

:::cards
- [Slack](/docs/workspace-connections/slack): Volledige gids voor voorwaarden en overzichten van werkruimteregels.
- [Mattermost](/docs/workspace-connections/mattermost): Referentie voor zelfgehoste chatintegratie.
- [Air-Gapped Installatie](/docs/installation/air-gapped): OneUptime offline draaien met interne PKI en privéregistries.
:::
