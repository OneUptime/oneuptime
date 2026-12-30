# Slack-integratie

Verbind uw zelf gehoste OneUptime met Slack. U maakt een Slack-app aan vanuit het manifest dat uw server genereert, geeft OneUptime de inloggegevens van de app en verbindt elk project met een werkruimte. OneUptime plaatst daarna incidenten, waarschuwingen en gepland onderhoud in uw kanalen, en uw team handelt ze vanuit Slack af.

Deze pagina is bedoeld voor wie de OneUptime-server beheert. Zodra Slack verbonden is, stelt u meldingsregels per project in: zie [Slack](/docs/workspace-connections/slack).

:::cards
- [De Slack-app instellen](#de-slack-app-instellen): Maak de app aan vanuit uw manifest en verbind een project.
- [Omgevingsvariabelen](#omgevingsvariabelen): De drie waarden die OneUptime van de app nodig heeft.
- [Netwerktoegang](#netwerktoegang-voor-zelf-gehoste-installaties): De callbacks die Slack moet kunnen bereiken.
- [Probleemoplossing](#probleemoplossing): Wat de meldingen op de Slack-pagina betekenen, en wat u kunt doen.
:::

## Hoe het werkt

De Slack-app is van uzelf: hij is geïnstalleerd in uw werkruimte en praat alleen met uw server. Het verkeer gaat twee kanten op, en elke richting heeft eigen netwerktoegang nodig.

```mermaid title="Een project met Slack verbinden en daarna gebruiken"
sequenceDiagram
    participant B as Uw browser
    participant O as OneUptime
    participant S as Slack
    B->>O: Connect with Slack
    O-->>B: Doorsturen naar Slack
    B->>S: De app toestaan
    S-->>B: Doorsturen naar<br/>/api/slack/auth
    B->>O: Eenmalige code
    O->>S: Code inwisselen<br/>voor een bottoken
    Note over O,S: Eenmaal verbonden
    O->>S: Berichten plaatsen,<br/>uitgaand HTTPS
    S->>O: Events, klikken,<br/>opdrachten, inkomend HTTPS
```

- **Uitgaand**: OneUptime roept de Web API van Slack aan om berichten te plaatsen, kanalen aan te maken en afbeeldingen te uploaden.
- **Inkomend**: Slack roept vier routes op uw server aan voor events, klikken op knoppen, menu's en slash-opdrachten. Elk verzoek is ondertekend met het signing secret van de app. OneUptime weigert een verzoek waarvan de handtekening niet klopt of waarvan de tijdstempel meer dan vijf minuten oud is.

## Voordat u begint

- Een Slack-werkruimte waarin u apps kunt aanmaken en installeren.
- Een openbare HTTPS-hostnaam voor OneUptime die Slack kan bereiken. Zie [Netwerktoegang](#netwerktoegang-voor-zelf-gehoste-installaties).
- Toegang tot de configuratie van de server: `config.env` bij Docker Compose, of uw Helm-values bij Kubernetes.
- Om een project te verbinden, de rol **Projecteigenaar**, **Projectbeheerder** of **Projectlid** in dat project.

## De Slack-app instellen

:::steps
### Stel de openbare URL in

OneUptime bouwt het app-manifest en elke callback-URL op uit `HOST` en `HTTP_PROTOCOL`. Stel ze in op de hostnaam die Slack zal aanroepen, via HTTPS:

:::tabs
@tab Docker Compose
```bash title="config.env"
HOST=oneuptime.example.com
HTTP_PROTOCOL=https
```
@tab Kubernetes
```yaml title="values.yaml"
host: oneuptime.example.com
httpProtocol: https
```
:::

Deze waarden genereren alleen URL's. Ze maken geen DNS-records, certificaten of firewallregels aan.

### Kopieer het app-manifest

Open **Projectinstellingen > Werkruimte > Slack**. Zolang Slack niet op de server is ingesteld, toont de pagina **Slack integreren met uw OneUptime-project** met het manifest dat voor uw hostnaam is gegenereerd. Het wordt ook geserveerd op `https://oneuptime.example.com/api/slack/app-manifest`.

Controleer of elke URL in het manifest met uw openbare hostnaam begint. Is dat niet zo, corrigeer dan eerst `HOST` en `HTTP_PROTOCOL` en pas de wijziging toe.

### Maak de Slack-app aan

Maak op [api.slack.com/apps](https://api.slack.com/apps) een nieuwe app aan vanuit een manifest, kies uw werkruimte en plak het manifest. Gebruik altijd het manifest dat uw eigen server genereert, zodat de URL's ervan bij uw hostnaam passen.

### Kopieer de inloggegevens van de app

Kopieer op de pagina **Basic Information** van de app, onder **App Credentials**, de **Client ID**, het **Client Secret** en het **Signing Secret**.

### Voeg de inloggegevens toe aan OneUptime

:::tabs
@tab Docker Compose
```bash title="config.env"
SLACK_APP_CLIENT_ID=YOUR_SLACK_APP_CLIENT_ID
SLACK_APP_CLIENT_SECRET=YOUR_SLACK_APP_CLIENT_SECRET
SLACK_APP_SIGNING_SECRET=YOUR_SLACK_APP_SIGNING_SECRET
```
@tab Kubernetes
```yaml title="values.yaml"
slackApp:
  clientId: "YOUR_SLACK_APP_CLIENT_ID"
  clientSecret: "YOUR_SLACK_APP_CLIENT_SECRET"
  signingSecret: "YOUR_SLACK_APP_SIGNING_SECRET"
```

Om de waarden in een Kubernetes-Secret te bewaren dat u zelf beheert, stelt u in plaats daarvan `slackApp.existingSecret` in: de `name` ervan, en de sleutels `clientIdKey`, `clientSecretKey` en `signingSecretKey`.
:::

### Pas de configuratie toe

:::tabs
@tab Docker Compose
```bash
npm run start
```

Dit maakt de containers opnieuw aan met de nieuwe `config.env`. `docker compose restart` leest die niet opnieuw in.
@tab Kubernetes
```bash
helm upgrade my-oneuptime oneuptime/oneuptime -f values.yaml
```
:::

Zodra OneUptime weer draait, toont **Projectinstellingen > Werkruimte > Slack** een knop **Verbinden met Slack** in plaats van het manifest.

### Verifieer de request-URL voor events

Verifieer in de **Event Subscriptions** van de Slack-app de request-URL. OneUptime beantwoordt de challenge van Slack pas als het signing secret is ingesteld; probeer het dus opnieuw als het mislukte terwijl u de app aanmaakte.

### Verbind het project

Kies in **Projectinstellingen > Werkruimte > Slack** de optie **Verbinden met Slack** en sta de app toe in Slack. Slack stuurt u terug naar dezelfde pagina, die nu uw werkruimte noemt.

### Verbind uw eigen Slack-account

Knoppen, formulieren en opdrachten handelen als de OneUptime-gebruiker die is gekoppeld aan het Slack-account dat ze gebruikt. Iedereen opent **Gebruikersinstellingen > Werkruimte > Slack** en kiest **Connect my account with Slack**. Wie geen account heeft verbonden, krijgt waar die drukte een antwoord met een knop **Connect Slack account**, die het in één stap koppelt.
:::

## Omgevingsvariabelen

| Docker Compose (`config.env`) | Helm (`values.yaml`) | Verplicht | Waarde |
| --- | --- | --- | --- |
| `SLACK_APP_CLIENT_ID` | `slackApp.clientId` | Ja | De **Client ID** van de app. Zonder deze toont de Slack-pagina de installatiehandleiding in plaats van **Verbinden met Slack**. |
| `SLACK_APP_CLIENT_SECRET` | `slackApp.clientSecret` | Ja | Het **Client Secret** van de app, waarmee de code die Slack teruggeeft wordt ingewisseld voor een token. |
| `SLACK_APP_SIGNING_SECRET` | `slackApp.signingSecret` | Ja | Het **Signing Secret** van de app. Elk verzoek van Slack wordt ermee gecontroleerd. |
| `HOST` | `host` | Ja | Uw openbare hostnaam, zonder het schema. |
| `HTTP_PROTOCOL` | `httpProtocol` | Ja | `https`. Slack roept alleen HTTPS-URL's aan. |

## Wat de app kan

Het manifest stelt deze functies in. Elke functie bereikt uw server via de getoonde route en werkt dus alleen als Slack die route kan bereiken.

| Functie | Wat ze doet | Route |
| --- | --- | --- |
| `/oneuptime` | Een incident melden, onderhoud plannen, zien wie er dienst heeft, iemand oproepen en OneUptime AI vragen stellen; `/oneuptime help` toont alle commando's | `POST /api/slack/command` |
| De snelkoppelingen **Create New Incident** en **Create Scheduled Event** | Een incident melden of onderhoud plannen vanuit de snelkoppelingen van Slack | `POST /api/slack/interactive` |
| Knoppen en formulieren in OneUptime-berichten | Bevestigen, oplossen, een notitie toevoegen, de status wijzigen, een on-callbeleid uitvoeren | `POST /api/slack/interactive` en `POST /api/slack/options-load` |
| Events | Vermeldingen, berichten, reacties en pins, bijvoorbeeld om een bericht als notitie op te slaan | `POST /api/slack/events` |
| Het tabblad **Home** van de app | Je diensten en de open incidenten en waarschuwingen, met knoppen om een incident te melden, onderhoud te plannen, iemand op te roepen en te zien wie dienst heeft | `POST /api/slack/events` en `POST /api/slack/interactive` |
| Een begroeting in elk kanaal waaraan de app wordt toegevoegd | Hoe je OneUptime AI een vraag stelt en waar je een meldingsregel toevoegt | `POST /api/slack/events` |
| Horen dat de app is verwijderd | De Slack-kaart van het project zegt meteen **Werkt niet**, en de Projecteigenaar en de Projectbeheerder krijgen een e-mail | `POST /api/slack/events` |

### Afbeeldingen in berichten

Beschrijvingen van incidenten en waarschuwingen kunnen screenshots bevatten, bijvoorbeeld die van een synthetische monitor (zie [Een schermafbeelding tonen](/docs/monitor/incident-alert-templating#een-schermafbeelding-tonen)). OneUptime toont ze in Slack-berichten door elk ervan als privébestand naar uw werkruimte te uploaden, en daarvoor is de botscope `files:write` nodig. Het gegenereerde manifest bevat die.

Hebt u uw Slack-app aangemaakt vanuit een ouder manifest, voeg dan `files:write` toe onder **OAuth & Permissions > Bot Token Scopes** (of werk de app bij vanuit het huidige manifest). Kies daarna opnieuw **Verbinden met Slack** in **Projectinstellingen > Werkruimte > Slack**, zodat de nieuwe scope wordt toegekend. Tot dan wordt elk screenshot getoond als de alternatieve tekst ervan.

### Gebruikersgroepen voor bereikbaarheid

Om de Slack-gebruikersgroep van een rooster gelijk te houden aan wie er dienst heeft (zie [Gebruikersgroepen voor bereikbaarheid](/docs/workspace-connections/slack#gebruikersgroepen-voor-bereikbaarheid)), zijn de botscopes `usergroups:read` en `usergroups:write` nodig. Het gegenereerde manifest bevat die.

Hebt u uw Slack-app aangemaakt vanuit een ouder manifest, voeg dan `usergroups:read` en `usergroups:write` toe onder **OAuth & Permissions > Bot Token Scopes** (of werk de app bij vanuit het huidige manifest). Kies daarna opnieuw **Verbinden met Slack** in **Projectinstellingen > Werkruimte > Slack**, zodat de nieuwe scopes worden toegekend. Tot dan zegt de kaart van het schema dat de Slack-app van OneUptime nog geen gebruikersgroepen mag wijzigen.

### Apps aangemaakt vanuit een ouder manifest

Een Slack-app die vanuit een eerder OneUptime-manifest is aangemaakt, registreert `/incident` en `/maintenance` als eigen commando's, die kunnen botsen met gelijknamige commando's van andere apps. Ze blijven werken en openen dezelfde formulieren als `/oneuptime incident` en `/oneuptime maintenance`. Werk de app bij vanuit het manifest dat uw server genereert om ze door `/oneuptime` te vervangen: open op [api.slack.com/apps](https://api.slack.com/apps) het **App Manifest** van de app, plak het manifest en sla op.

Een app die is aangemaakt vóór `/oneuptime page` heeft dezelfde update nodig: tot die er is, kan `/oneuptime page` niet zien wie u met @ noemt, en opent het een formulier om hen te kiezen in plaats van hen meteen op te roepen. Kies daarna opnieuw **Verbinden met Slack** in **Projectinstellingen > Werkruimte > Slack**, zodat de scope `users:read.email` die het manifest toevoegt wordt toegekend: daarmee wordt iemand van wie het Slack-account niet aan OneUptime is gekoppeld, gevonden via diens e-mailadres.

Een app die vóór het tabblad **Home** is gemaakt, heeft dezelfde update nodig: zolang hij die niet heeft, toont Slack geen tabblad **Home** voor de app, en plaatst de app geen begroeting in een kanaal waaraan hij wordt toegevoegd. De update zet het tabblad aan en abonneert de app op de events `app_home_opened` en `member_joined_channel`. Er komt geen scope bij, dus hoeft er niets opnieuw gekoppeld te worden.

Een app die voor een hele organisatie op Slack Enterprise Grid is geïnstalleerd, heeft dezelfde update nodig om te horen wanneer een beheerder OneUptime aan een van de workspaces van de organisatie toevoegt of eruit verwijdert. De update abonneert de app op de events `team_access_granted` en `team_access_revoked`, en OneUptime leest de workspaces dan meteen opnieuw. Tot die tijd leest het ze opnieuw wanneer ze nodig zijn en meer dan 10 minuten geleden voor het laatst zijn gelezen, of wanneer iemand op de kaart **Slack-werkruimtes** op **Vernieuwen** klikt. Er komt geen scope bij, dus hoeft er niets opnieuw gekoppeld te worden.

Een app die is gemaakt voordat OneUptime hoorde wanneer de app werd verwijderd, heeft dezelfde update nodig om dat meteen te zeggen. De update abonneert de app op de events `app_uninstalled` en `tokens_revoked`: wanneer de app uit een workspace wordt verwijderd, of het token van zijn bot wordt ingetrokken, zegt de Slack-kaart van elk project dat ermee verbonden is **Werkt niet**, en krijgen de Projecteigenaar en de Projectbeheerder een e-mail. Tot die tijd merkt OneUptime het pas bij het eerste bericht dat Slack weigert. Er komt geen scope bij, dus hoeft er niets opnieuw gekoppeld te worden.

## Netwerktoegang voor zelf gehoste installaties

### Verkeersrichting en endpoints

| Verkeer | Benodigde toegang |
| --- | --- |
| OneUptime naar Slack | DNS en uitgaand HTTPS via TCP 443 naar `slack.com` voor Web API-aanroepen en de uitwisseling van het OAuth-token; `hooks.slack.com` voor antwoord-URL's van opdrachten en meldingen via incoming webhooks, als die worden gebruikt |
| Slack naar OneUptime | Openbaar HTTPS via TCP 443 naar de vier POST-routes hieronder, voor de volledige integratie |
| Browser van de gebruiker naar OneUptime | Toegang tot het dashboard en OAuth-omleidingen naar `/api/slack/auth/:projectId/:userId` en `/api/slack/auth/:projectId/:userId/user`; deze kunnen via de VPN van de gebruiker bereikbaar blijven |

De uitgaande domeinen beschrijven de Slack-integratie van OneUptime, geen volledige allowlist voor Slack-clients of elke Slack-functie. Een Slack-*incoming webhook* wordt door Slack gehost: OneUptime stuurt ernaartoe, dus het is geen inkomend endpoint op uw server. Zie de [handleiding voor incoming webhooks](https://docs.slack.dev/messaging/sending-messages-using-incoming-webhooks/) van Slack.

Stuur deze callbacks via de ingress door naar OneUptime:

| Methode en pad | Doel |
| --- | --- |
| `POST /api/slack/events` | Verificatie van de Events API, reacties, pins, vermeldingen en berichten |
| `POST /api/slack/interactive` | Knoppen, snelkoppelingen, ingediende modals, en `/incident` en `/maintenance` van een oudere app |
| `POST /api/slack/options-load` | Verzoeken om opties van interactieve menu's |
| `POST /api/slack/command` | Opdracht `/oneuptime` |

OAuth is een [omleiding in de browser, gevolgd door een tokenuitwisseling op de server](https://docs.slack.dev/authentication/installing-with-oauth/). Het manifest registreert `/api/slack/auth` als voorvoegsel van de omleidings-URL, en OneUptime voegt de paden voor project en gebruiker toe wanneer het de autorisatie start. Toegang vanuit de browser alleen laat Slack geen events of klikken op knoppen bezorgen.

### Privé-installaties en beveiliging van callbacks

```mermaid title="De Slack-callbacks publiceren vanuit een privé-installatie"
flowchart TB
    Slack["Slack"] -->|HTTPS 443| GW["Openbare gateway"]
    GW -->|"/api/slack/* alleen POST"| ING["OneUptime-ingress"]
    Users["Medewerkers via VPN"] --> ING
    ING --> App["OneUptime-app"]
```

Gebruik openbare DNS en een gateway met een publiek vertrouwd HTTPS-certificaat, een volledige certificaatketen en een privéroute naar uw OneUptime-ingress. Sta inkomend TCP 443 naar de gateway toe en stuur alleen de vier callbackroutes hierboven door. Een privé-`ClusterIP`, een interne DNS-naam of de VPN-verbinding van een medewerker is voor Slack niet bereikbaar. Met split-DNS kunnen het dashboard en de OAuth-routes onder dezelfde hostnaam privé blijven.

Genereer het manifest opnieuw en werk de Slack-app bij na een wijziging van de hostnaam.

Behoud via de gateway:

- de methode, het pad, de querystring en de oorspronkelijke body;
- `Content-Type`, `X-Slack-Signature` en `X-Slack-Request-Timestamp`;
- de openbare host en het HTTPS-schema, via vertrouwde proxyheaders.

Zonder de callbackroutes uit van browser-SSO, CAPTCHA en aanmeldpagina's van de proxy, en behoud de controles van OneUptime op het signing secret en de tijdstempel. Houd de klok van de server gesynchroniseerd: een verzoek dat meer dan vijf minuten afwijkt, wordt geweigerd. Slack documenteert de [verificatie van de handtekening van verzoeken](https://docs.slack.dev/authentication/verifying-requests-from-slack/); een controle op het bron-IP vervangt die niet.

### Toegang controleren en de beperkingen begrijpen

:::steps
1. Verifieer in de **Event Subscriptions** van de Slack-app de request-URL. Slack stuurt een [POST-challenge en controleert TLS](https://docs.slack.dev/apis/events-api/using-http-request-urls/).
2. Stuur een testmelding, voer een slash-opdracht uit, klik op een knop in een incidentbericht en activeer een event waarop u bent geabonneerd.
3. Controleer de logs van de gateway en van OneUptime op mislukte bezorgingen, zonder geheimen te loggen.
:::

Slack verwacht snelle bevestigingen, waaronder [een antwoord binnen drie seconden bij interacties](https://docs.slack.dev/interactivity/handling-user-interaction/). Een GET in de browser of een geslaagd uitgaand bericht verifieert deze POST-callbacks niet.

> [!WARNING]
> Als alle inkomende verbindingen verboden zijn, kan een al geautoriseerde app nog steeds berichten sturen via uitgaand HTTPS, maar events, knoppen, snelkoppelingen en opdrachten werken niet. Het manifest van OneUptime gebruikt HTTP-callbacks en schakelt Socket Mode uit; Socket Mode van Slack inschakelen is geen ondersteunde vervanging voor deze routes.

De [instellingen voor toegang tot privénetwerken](/docs/self-hosted/private-network-access) regelen uitgaande verzoeken naar privébestemmingen. Ze stellen geen callbacks open voor Slack.

## Probleemoplossing

### Het verbinden is niet voltooid

Als Slack u terugstuurt en de verbinding niet tot stand is gekomen, toont de Slack-pagina waarvandaan u begon (**Projectinstellingen > Werkruimte > Slack**, of uw eigen **Gebruikersinstellingen > Werkruimte > Slack** als u uw account verbond) **Slack is niet verbonden**, met één zin in uw taal die zegt waarom. De rest van de pagina laadt zoals gewoonlijk, zodat u daar meteen opnieuw kunt verbinden. Wat Slack zelf antwoordde, toont ze nooit: dat staat met de reden in het log van de OneUptime-server.

| De pagina zegt | Wat u doet |
| --- | --- |
| **"Deze verbindingslink is ongeldig, verlopen of al gebruikt. Begin opnieuw."** | De link werkt één keer, 15 minuten lang, in de browser die hem startte. Begin opnieuw vanaf de Slack-pagina en rond het in Slack binnen 15 minuten af, in dezelfde browser. |
| **"Je hebt geen toestemming om dit project met Slack te verbinden."** | OneUptime in Slack installeren vereist **Projecteigenaar**, **Projectbeheerder** of **Projectlid**. Dat wordt opnieuw gecontroleerd wanneer Slack u terugstuurt, dus een rol die u intussen is afgenomen, beëindigt de verbinding ook hier. |
| **"Je bent geen lid meer van dit project."** | Om uw eigen Slack-account te verbinden, moet u lid van het project zijn wanneer Slack u terugstuurt. |
| **"Dit project is nog niet verbonden met een Slack-werkruimte."** | Installeer OneUptime eerst in Slack vanuit **Projectinstellingen > Werkruimte > Slack** en verbind daarna uw eigen account. |
| **"Je bent aangemeld bij een andere Slack-werkruimte dan die waarmee dit project verbonden is."** | Verbind uw account terwijl u bent aangemeld bij de Slack-werkruimte waarin het project is geïnstalleerd. |
| **"Je bent bij Slack aangemeld als iemand anders dan de persoon die in Slack op de koppelknop drukte, dus er is niets gekoppeld."** | Een knop **Connect Slack account** werkt alleen voor het Slack-account dat hem indrukte. Meld je bij Slack aan als jezelf, of vraag de persoon die hem indrukte om erop te drukken. |
| **"De verbinding is geannuleerd, dus er is niets gewijzigd."** | Het verzoek is in Slack niet toegestaan. Begin opnieuw en sta het toe. |
| **"Slack is niet ingesteld op deze OneUptime-server."** | Stel `SLACK_APP_CLIENT_ID` en `SLACK_APP_CLIENT_SECRET` in (zie [Omgevingsvariabelen](#omgevingsvariabelen)) en start OneUptime opnieuw. |
| **"OneUptime kon het verbinden niet afronden. Probeer het opnieuw."** | Slack antwoordde met een fout, of een verzoek of een schrijfactie mislukte bij het afronden. Het log van de OneUptime-server zegt welke. Probeer het opnieuw; blijft het gebeuren, controleer dan het log en de instellingen van de Slack-app. |

### Wanneer OneUptime-gezondheid zegt dat de Slack-app niet werkt

De instellingen van de Slack-app zijn die van de server, dus wanneer ze niet meer werken, werkt Slack in alle projecten tegelijk niet meer. OneUptime controleert ze terwijl Slack wordt gebruikt, en **OneUptime-gezondheid** en **Serverinstelling** in het Admin Dashboard zeggen wat er mis is, met de oplossing. `npm run doctor` toont dezelfde bevinding.

| OneUptime-gezondheid zegt | Wat u moet doen |
| --- | --- |
| OneUptime weigert de verzoeken van Slack: hun handtekening komt niet overeen met `SLACK_APP_SIGNING_SECRET` | De verzoeken van Slack worden al 10 minuten of langer geweigerd, en sindsdien is er geen enkel aangenomen, dus knoppen, slash-commando's en events doen niets. Kopieer het **Signing Secret** opnieuw van de pagina **Basic Information** van de app, stel `SLACK_APP_SIGNING_SECRET` in en [pas de configuratie toe](#pas-de-configuratie-toe). De bevinding verdwijnt bij het volgende verzoek van Slack dat wel overeenkomt. |
| Slack weigert de client-ID of het clientgeheim van de Slack-app | Slack antwoordde op een verbinding met `invalid_client_id` of `bad_client_secret`, dus geen enkel project kan Slack koppelen en niemand kan ermee inloggen. Kopieer de **Client ID** en het **Client Secret** opnieuw (het nieuwe, als u het opnieuw hebt gegenereerd), stel `SLACK_APP_CLIENT_ID` en `SLACK_APP_CLIENT_SECRET` in en pas de configuratie toe. De bevinding verdwijnt bij de volgende verbinding die wordt voltooid. |
| De Slack-app is maar gedeeltelijk ingesteld | Sommige van de drie instellingen zijn ingesteld en andere niet. Stel alle drie in, zoals in [Omgevingsvariabelen](#omgevingsvariabelen). |

Totdat Slack de server een verzoek stuurt, zoals een druk op een knop, zegt Serverinstelling dat de app nog niet is gecontroleerd, en een wijziging van de instellingen start de controle opnieuw. Een verzoek met een ontbrekende, ongeldige of verouderde handtekening wordt net als voorheen geweigerd en nooit meegeteld. Een verzoek waarvan de handtekening niet overeenkomt, telt alleen mee als het bedoeld is voor een Slack-workspace of -organisatie waarmee een project op deze server verbonden is: iedereen kan de server zo'n verzoek sturen.

### Andere problemen

:::details Slack kan de request-URL voor events niet verifiëren
OneUptime beantwoordt de challenge van Slack alleen als `SLACK_APP_SIGNING_SECRET` is ingesteld en het verzoek aankomt. Stel het signing secret in, pas de configuratie toe en probeer de verificatie opnieuw. Mislukt die nog steeds, controleer dan of `POST /api/slack/events` vanaf internet bereikbaar is met een publiek vertrouwd certificaat.
:::

:::details Knoppen en slash-opdrachten doen niets, maar meldingen komen aan
Meldingen zijn uitgaand en werken dus zonder inkomende toegang. Knoppen, snelkoppelingen en opdrachten zijn inkomend: controleer of Slack `POST /api/slack/interactive` en `POST /api/slack/command` kan bereiken, en of de gateway de body en de headers `X-Slack-Signature` en `X-Slack-Request-Timestamp` behoudt.
:::

:::details De app zegt dat mijn Slack-account niet met OneUptime is verbonden
Knoppen, formulieren en opdrachten hebben uw Slack-account nodig, gekoppeld aan uw OneUptime-gebruiker. Druk in het antwoord van de app op **Connect Slack account**, of open **Gebruikersinstellingen > Werkruimte > Slack** en kies **Connect my account with Slack**. Bent u uit het project verwijderd, dan zegt de app dat in plaats daarvan, en worden acties vanuit Slack geweigerd.
:::

:::details Screenshots verschijnen als tekst
De Slack-app mist de scope `files:write`. Zie [Afbeeldingen in berichten](#afbeeldingen-in-berichten).
:::

## Volgende stappen

:::cards
- [Slack](/docs/workspace-connections/slack): Maak meldingsregels en samenvattingen voor het project.
- [Microsoft Teams-integratie](/docs/self-hosted/microsoft-teams-integration): Stel ook de Teams-bot op uw server in.
- [Toegang tot privénetwerk](/docs/self-hosted/private-network-access): Laat workflows en webhooks interne tools bereiken.
:::
