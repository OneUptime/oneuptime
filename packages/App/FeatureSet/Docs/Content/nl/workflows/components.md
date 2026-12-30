# Workflow-componenten

Componenten zijn de blokken die je na de trigger toevoegt. Elk doet één ding — een bericht sturen, een API aanroepen, een voorwaarde controleren, een OneUptime-record wijzigen — en neemt daarna een van zijn uitgangen naar de blokken die erop zijn aangesloten. Deze pagina is de catalogus: wat elk blok nodig heeft, wat het teruggeeft en wanneer het welke uitgang neemt.

Je hebt haar zelden open nodig tijdens het bouwen. De instellingen van elk blok eindigen met **How to use**: wat het blok doet, de stappen om het in te stellen, een voorbeeld dat uit je eigen workflow is opgebouwd en de fouten die vaak worden gemaakt. Zie [Een workflow maken](/docs/workflows/authoring) voor het toevoegen en verbinden van blokken.

:::cards
- [Een bericht sturen](#slack): Slack, Microsoft Teams, Discord, Telegram, IRC, Mattermost en e-mail.
- [Een API aanroepen](#api): Stuur een verzoek naar elke HTTP-API en lees het antwoord.
- [Logica toevoegen](#conditions): Vertakken op een waarde, gegevens omvormen, wachten of loggen.
- [Werken met OneUptime-records](#oneuptime-datacomponenten): Monitoren, incidenten en meer vinden, aanmaken, bijwerken en verwijderen.
:::

## Welk component moet ik gebruiken?

| Om…                                                           | Gebruik                                                           |
| ------------------------------------------------------------- | ----------------------------------------------------------------- |
| In een chattool te posten                                     | [Slack](#slack), [Microsoft Teams](#microsoft-teams), [Discord](#discord), [Telegram](#telegram), [IRC](#irc) of [Mattermost](#mattermost) |
| Een e-mail via je eigen mailserver te sturen                  | [Email](#email)                                                   |
| Een persoon, een team of wie bereikbaarheidsdienst heeft op te roepen | [Paging](#paging) |
| Een andere API of je eigen dienst aan te roepen               | [API](#api)                                                       |
| Tekst samen te vatten, te classificeren of op te stellen      | [Generate Text with AI](#generate-text-with-ai)                   |
| Afhankelijk van een waarde het ene of het andere pad te nemen | [Conditions](#conditions)                                         |
| Afhankelijk van een waarde een van meerdere paden te nemen    | [Switch / Case](#switch-case)                                     |
| Alleen door te gaan als een paar regels JavaScript dat zeggen | [Check With JavaScript](#check-with-javascript) |
| Gegevens tussen twee blokken om te vormen                     | [JSON](#json) of [Custom Code](#custom-code)                      |
| Te wachten vóór het volgende blok                             | [Sleep](#sleep)                                                   |
| Een andere workflow te starten                                | [Execute Workflow](#execute-workflow)                             |
| De afbeeldingen die de Markdown van een record toont aan een e-mail toe te voegen | [Bestanden uit Markdown ophalen](#get-files-from-markdown) |
| De bijlagen van een notitie, of de aangepaste bestandsvelden van een record, aan een e-mail toe te voegen | [Bijlagen uit record ophalen](#get-attachments-from-record) |
| Incidenten, monitoren en andere records te lezen of te wijzigen | [OneUptime-datacomponenten](#oneuptime-datacomponenten)         |
| Incidenten of waarschuwingen voor de problemen van een ander hulpmiddel te openen, te bevestigen en op te lossen | [Incidenten en waarschuwingen uit andere hulpmiddelen](#incidenten-en-waarschuwingen-uit-andere-hulpmiddelen) |
| Een Zabbix-probleem te bevestigen of te sluiten | [Zabbix](#zabbix) |
| Een persoon te vragen een fix voor een OpenStack-cloud goed te keuren | [Een OpenStack-fix voorstellen](#propose-an-openstack-fix) |

Een specifiek blok is beter dan een algemeen: het Slack-blok kent de limieten van Slack, en een recordblok kent de velden van het record, dus je krijgt duidelijkere fouten en logboeken dan van een **API**-blok dat hetzelfde werk doet.

## Hoe elk blok werkt

Een blok draait als het blok ervoor de uitgang neemt die erop is aangesloten. Het leest zijn instellingen, doet zijn werk en neemt daarna een van zijn uitgangen. Alleen de blokken die op die uitgang zijn aangesloten, draaien daarna.

```mermaid title="Een blok neemt een van zijn uitgangen"
flowchart TB
    trigger["Bij aanmaken: Incident"] -->|"Succes"| post["API-aanroep POST (JSON)"]
    post -->|"Succes: een 2xx-antwoord"| slack["Bericht naar Slack sturen"]
    post -->|"Fout: geen antwoord, of geen 2xx"| log["Logboek"]
```

- **Instellingen** zijn wat je invult. Instellingen met **(Optioneel)** mogen leeg blijven. Minder gebruikte instellingen zijn ingeklapt onder **Meer velden**.
- **Uitvoer** zijn de punten aan de onderrand. De meeste blokken hebben **Succes** en **Fout**; [Conditions](#conditions) heeft **Ja** en **Nee**, en [Switch / Case](#switch-case) heeft er een voor elk van zijn gevallen, plus **Standaard**.
- **Returns** zijn de waarden die een blok aan latere blokken doorgeeft, zoals de **Antwoordlichaam** van een API. Een later blok leest er een met `{{local.components.<block ID>.returnValues.<value ID>}}`; de knop **{ }** in een instelling voegt hem voor je in. Zie [Variabelen](/docs/workflows/variables#componentuitvoer-data-uit-eerdere-blokken).

Een blok dat **Fout** neemt, geeft de fout door aan de blokken die op **Fout** zijn aangesloten, en de uitvoering gaat daar verder. Is er niets op **Fout** aangesloten, dan mislukt de uitvoering: wat ze verder nog deed, loopt door, daarna eindigt ze met de status **Fout**, en de vermelding van het blok in **Stappen** van de uitvoering zegt waarom. Een verplichte instelling die leeg is gelaten, of een instelling die nooit kan werken, stopt de uitvoering daarentegen met een fout.

## API

Doe een HTTP-verzoek naar elke URL. Er is één blok per methode: **API-aanroep GET (JSON)**, **API-aanroep POST (JSON)**, **API-aanroep PUT (JSON)**, **API-aanroep PATCH (JSON)** en **API-aanroep DELETE (JSON)**.

| Instelling          | Wat het doet                                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **URL**             | Het adres om aan te roepen, `http` of `https`.                                                                                       |
| **Verzoeklichaam**    | De JSON om te versturen. Meestal hebben alleen `POST`-, `PUT`- en `PATCH`-verzoeken er een nodig.                                    |
| **Aanvraagheaders** | Headers om mee te sturen, zoals een API-sleutel. Onder **Meer velden**. Hun waarden zijn verborgen in het logboek van de uitvoering. |
| **Zelfondertekende certificaten toestaan** | Onder **Meer velden**, standaard uit. Staat deze aan, dan neemt het blok elk certificaat dat de server toont, zodat een zelfondertekend certificaat werkt, maar controleert het noch de hostnaam noch de geldigheidsdatums, en kan iedereen op het netwerkpad het verzoek, headers inbegrepen, lezen en het antwoord wijzigen. |
| **CA-certificaat** | Onder **Meer velden**, zolang **Zelfondertekende certificaten toestaan** uit staat. Het certificaat, in PEM, van de CA die het certificaat van de server heeft ondertekend, of dat van de server zelf als het zelfondertekend is. Het blok vertrouwt dan alleen dat certificaat, en controleert nog steeds de hostnaam en de geldigheidsdatums. |
| **Nieuwe pogingen** | Onder **Meer velden**, optioneel. Aantal nieuwe pogingen als het verzoek mislukt door een tijdelijke fout (0 tot 5). Standaard 0. |
| **Vertraging tussen pogingen (ms)** | Onder **Meer velden**, optioneel. Begindrempel in milliseconden vóór de eerste nieuwe poging (verdubbelt bij elke poging). Standaard 1000. |

| Uitgang     | Wanneer                                                                                        |
| ----------- | ---------------------------------------------------------------------------------------------- |
| **Succes** | De server antwoordde met een 2xx-status.                                                       |
| **Fout**   | Het verzoek mislukte: de server was niet bereikbaar, of antwoordde met een andere status.      |

Hoe dan ook geeft het blok **Status van het antwoord**, **Reactieheaders** en **Antwoordlichaam** terug, plus **Fout** met de reden als het mislukte. Lees één veld van een JSON-antwoord door de naam ervan aan de verwijzing toe te voegen, zoals in `{{local.components.api-get-1.returnValues.response-body.id}}`.

Een blok leest hoogstens 10 MB van een antwoord. Een groter antwoord wordt niet gelezen: het blok neemt **Fout**, met de reden.

Omleidingen worden niet gevolgd, dus richt het blok op het adres dat antwoordt. Verzoeken gaan vanuit OneUptime de deur uit: een URL die naar een privénetwerkadres verwijst, wordt geweigerd tenzij een beheerder van een zelf gehoste installatie die toestaat, en de uitvoering stopt met de reden. Zie [Uitgaande netwerktoegang](/docs/workflows/configuration#uitgaande-netwerktoegang).

Een server waarvan het certificaat door hemzelf of door je eigen CA is ondertekend, wordt geweigerd totdat het blok hem vertrouwt: het blok neemt **Fout**, er wordt niets verzonden, en **Fout** zegt wat je moet wijzigen. Plak het certificaat dat het heeft ondertekend in **CA-certificaat**: dat van de CA, of dat van de server zelf als het zelfondertekend is. Het blok controleert het certificaat van de server dan daartegen, hostnaam en geldigheidsdatums inbegrepen, zodat een server die zich alleen voordoet als de jouwe nog steeds wordt geweigerd. Zet **Zelfondertekende certificaten toestaan** alleen aan als je er geen kunt plakken. Beide gelden alleen voor het verzoek van dit blok, nooit voor een ander blok, een ander verzoek van OneUptime of de verbinding met een uitgaande proxy. Een server met zo'n certificaat staat meestal in je eigen netwerk, dat het blok alleen bereikt als een beheerder van een zelf gehoste installatie privénetwerkadressen toestaat, zoals hierboven beschreven.

**API-aanroep GET op ID (JSON)** leest één item op een ID dat ergens anders vandaan kwam, zoals de issuesleutel die een webhook stuurde. Zet `{id}` in de **URL** waar het ID hoort, zoals in `https://your-domain.atlassian.net/rest/api/3/issue/{id}`, en het ID in **ID**. Het blok zet het ID er alleen in als het een eenvoudig ID is, hooguit 200 letters, cijfers, streepjes en underscores, en codeert het toch met procenttekens: al het andere, zoals `x/../users`, neemt **Fout** voordat er een verzoek wordt verstuurd, zodat tekst van buiten het verzoek niet ergens anders heen kan sturen. Verder werkt het zoals **API-aanroep GET (JSON)** en geeft het dezelfde waarden terug.

## AI

### Generate Text with AI

Genereer één tekstantwoord op basis van een prompt en optionele JSON-context. Het blok gebruikt de standaard-LLM-provider van het project, of de globale provider van de installatie als het project er geen heeft. Providers worden centraal ingesteld onder **Projectinstellingen → AI → LLM-providers**; hun sleutels en endpoints zijn nooit instellingen van het blok.

| Instelling                | Wat het doet                                                                                                                                                      |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Systeeminstructies**   | Optionele aanwijzingen voor de rol, de toon en de beperkingen van het model.                                                                                     |
| **Prompt**                | De taak. Die wordt verstuurd precies zoals je hem typt, dus Markdown werkt, en hij kan variabelen en waarden uit eerdere blokken bevatten.                       |
| **Context**               | Optionele JSON die je bewust meestuurt. Die wordt toegevoegd na een expliciete markering voor het einde van het bericht en behandeld als onbetrouwbare gegevens. |
| **Temperatuur**           | Onder **Meer velden**. De variatie, van `0` tot `1`; de standaardwaarde is `0.2`, voor voorspelbare automatisering. Huidige Claude-modellen, Opus 4.7 en later en elk Claude 5-model, kiezen hun eigen sampling: OneUptime laat **Temperatuur** weg uit hun verzoeken, dus op hen heeft het geen effect. |
| **Maximaal aantal uitvoertokens** | Onder **Meer velden**. Van `1` tot `4096`; de standaardwaarde is `1024`.                                                                                         |
| **Observability-hulpmiddelen gebruiken** | Onder **Meer velden**. Standaard uit. Indien ingeschakeld kan het model begrensde alleen-lezen query's uitvoeren op logboeken, metrieken, traces, uitzonderingen, incidenten, SLOs en recente wijzigingen van dit project. |
| **Maximaal aantal stappen** | Onder **Meer velden** wanneer **Observability-hulpmiddelen gebruiken** is ingeschakeld. Van `1` tot `15`; de standaardwaarde is `5`. |
| **Uitvoer-JSON-schema** | Onder **Meer velden**. Optioneel JSON-schema. Indien ingesteld wordt het antwoord geparseerd en gevalideerd tegen het schema en teruggegeven in **Gestructureerde uitvoer**. |

System Instructions, Prompt en de geserialiseerde Context zijn samen beperkt tot 50.000 tekens. Een afbeelding die er als base64 in zit, zoals de schermafbeelding van een synthetische monitor in de beschrijving van een incident, wordt vóór het meten vervangen door een korte notitie zoals `[image omitted: PNG, 340 KB]`, omdat het model tekst leest, geen afbeeldingen. Het logboek van de uitvoering zegt wat er is weggelaten. Het verzoek aan de provider duurt hooguit 60 seconden en wordt één keer geprobeerd. Per project kunnen hooguit drie AI-verzoeken van workflows tegelijk lopen.

Het geeft **Antwoord** terug (de gegenereerde tekst), **Gestructureerde uitvoer** (gevalideerde JSON wanneer **Uitvoer-JSON-schema** is ingesteld), **Provider** en **Model** (wat antwoordde), **Totaal aantal tokens** en **Voltooiingstokens** (het gebruik dat de provider rapporteerde), **Tool-aanroepen** en **Gebruikte stappen** (alleen-lezen toolgebruik en modelbeurten), **LLM-logboek-ID** (de vermelding van de aanroep in de AI-logboeken) en **Fout**.

Sluit **Succes** aan op de blokken die het antwoord gebruiken, en **Fout** op een terugvaloptie: fouten in validatie, toegang, provider, budget, facturering en time-out nemen allemaal dat pad. Standaard stuurt het blok geen tools mee; wanneer **Observability-hulpmiddelen gebruiken** is ingeschakeld zijn alleen alleen-lezen OneUptime-query's beschikbaar, dus het model kan zelf geen gegevens wijzigen of externe API's aanroepen.

> [!WARNING]
> Uitvoer van het model is onbetrouwbare tekst. Controleer die voordat ze klanten bereikt, en laat vrije AI-tekst nooit in zijn eentje over een destructieve actie beslissen. Zie [AI-componenten](/docs/workflows/configuration#ai-componenten) voor wat er naar de provider gaat, wat er wordt gelogd en wat het kost.

## Slack

Post een bericht in een Slack-kanaal via de Slack-verbinding van je project of een inkomende webhook.

| Instelling                     | Wat het doet                                                                                                                                                                                                 |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Gekoppeld Slack-kanaal** | Optioneel. Een kanaal uit je gekoppelde Slack-werkruimte, of een kanaalnaam of ID. Laat leeg om hieronder een Slack Incoming Webhook URL te gebruiken. |
| **URL van inkomende Slack-webhook** | De webhook van het kanaal waarin je wilt posten. Die moet beginnen met `https://hooks.slack.com/services/`. De handleiding van Slack om [er een te maken](https://api.slack.com/messaging/webhooks) kost een paar minuten. |
| **Berichttekst**               | De tekst om te versturen. Die wordt verstuurd precies zoals je hem typt, dus gebruik de eigen opmaak van Slack: `*bold*`, `_italic_`, `~strikethrough~` en `<https://example.com|a link>`. Een tekst die langer is dan één Slack-sectie (3.000 tekens) gaat als meerdere secties; na tien secties wordt hij afgekapt en eindigt hij met "… (truncated — see OneUptime for the full text)". |
| **Nieuwe pogingen** | Onder **Meer velden**, optioneel. Aantal nieuwe pogingen als het verzoek mislukt door een tijdelijke fout (0 tot 5). Standaard 0. |
| **Vertraging tussen pogingen (ms)** | Onder **Meer velden**, optioneel. Begindrempel in milliseconden vóór de eerste nieuwe poging (verdubbelt bij elke poging). Standaard 1000. |

**Succes** gaat af als Slack het bericht aannam en **Fout** als Slack het weigerde, met de reden van Slack in **Fout**. Met een **Gekoppeld Slack-kanaal** post het blok via de Slack-verbinding van je project, zonder via de webhook in zijn instellingen.

## Microsoft Teams

Post een bericht in een Microsoft Teams-kanaal. Het blok heet **Bericht naar Teams sturen**.

| Instelling                     | Wat het doet                                                                                                                                                                                                                                  |
| ------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Gekoppeld Teams-team** | Optioneel. Een team uit je gekoppelde Microsoft Teams-werkruimte, of een team-ID, gebruikt bij een gekoppeld Teams-kanaal. |
| **Gekoppeld Teams-kanaal** | Optioneel. Een kanaal uit je gekoppelde Microsoft Teams-werkruimte, of een kanaalnaam of ID. Laat leeg om hieronder een Teams Incoming Webhook URL te gebruiken. |
| **Teams-webhook-URL voor inkomende berichten** | De kanaalwebhook om in te posten, een `https`-URL op `office.com`, `office365.com`, `logic.azure.com`, `logic.azure.us`, `environment.api.gov.powerplatform.microsoft.us`, `environment.api.high.powerplatform.microsoft.us`, `environment.api.appsplatform.us` of `environment.api.powerplatform.com`. De handleiding van Microsoft laat zien hoe je [er een maakt met Teams Workflows](https://support.microsoft.com/en-us/teams/apps-service/create-incoming-webhooks-with-workflows-for-microsoft-teams). |
| **Berichttekst**               | De tekst om te versturen. Een bericht dat groter is dan een inkomende webhook aanneemt (ongeveer 12.000 tekens, gemeten zoals het wordt verstuurd) wordt afgekapt en eindigt met "… (truncated — see OneUptime for the full text)".             |
| **Nieuwe pogingen** | Onder **Meer velden**, optioneel. Aantal nieuwe pogingen als het verzoek mislukt door een tijdelijke fout (0 tot 5). Standaard 0. |
| **Vertraging tussen pogingen (ms)** | Onder **Meer velden**, optioneel. Begindrempel in milliseconden vóór de eerste nieuwe poging (verdubbelt bij elke poging). Standaard 1000. |

## Discord

Post een bericht in een Discord-kanaal via een inkomende webhook.

| Instelling                       | Wat het doet                                                                                                                                       |
| -------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Discord-webhook-URL voor inkomende berichten** | De webhook van het kanaal, een `https`-URL op `discord.com` of `discordapp.com`.                                                                   |
| **Berichttekst**                 | De tekst om te versturen. Een bericht van meer dan 2.000 tekens, de limiet van Discord, wordt afgekapt en eindigt met "… (truncated — see OneUptime for the full text)". |
| **Nieuwe pogingen** | Onder **Meer velden**, optioneel. Aantal nieuwe pogingen als het verzoek mislukt door een tijdelijke fout (0 tot 5). Standaard 0. |
| **Vertraging tussen pogingen (ms)** | Onder **Meer velden**, optioneel. Begindrempel in milliseconden vóór de eerste nieuwe poging (verdubbelt bij elke poging). Standaard 1000. |

## Telegram

Stuur een bericht naar een Telegram-chat met een bot.

| Instelling             | Wat het doet                                                                                                                                       |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Telegram-bottoken** | Het token dat BotFather je bot gaf, zoals `123456789:ABCdef…`. Een token met een andere vorm stopt de uitvoering, zonder dat het token in het logboek komt. |
| **Chat-ID**            | De chat om in te posten: de ID ervan, of de `@username` van een kanaal. Voeg de bot eerst toe aan de groep of het kanaal. Om iemand een bericht te sturen, moet die persoon eerst een chat met de bot zijn begonnen. |
| **Berichttekst**       | De tekst om te versturen. Een bericht van meer dan 4.096 tekens, de limiet van Telegram, wordt afgekapt en eindigt met "… (truncated — see OneUptime for the full text)". |

Als Telegram het bericht weigert, gaat **Fout** af met de reden van Telegram.

## IRC

Post een bericht in een IRC-kanaal op elk IRC-netwerk: Libera.Chat, OFTC of een eigen server. IRC heeft geen webhooks, dus het blok maakt zelf verbinding met de server, gaat het kanaal in, stuurt het bericht en vertrekt weer.

| Instelling       | Wat het doet                                                                                                                                                                                                                                       |
| ---------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **IRC-server**   | De hostnaam van de server, zoals `irc.libera.chat`. Alleen de naam: geen `ircs://` en geen poort.                                                                                                                                                  |
| **Kanaal**      | Het kanaal om in te posten, zoals `#ops`. Het moet een kanaal zijn: een bijnaam die je hier typt, wordt geweigerd in plaats van een privébericht te krijgen.                                                                                       |
| **Berichttekst** | De tekst om te versturen. Elke regel gaat als een eigen IRC-bericht, en een lange regel wordt opgesplitst zodat hij past. Een bericht wordt als hooguit 15 IRC-regels verstuurd: een langer bericht wordt ingekort, en de laatste regel zegt dat. IRC heeft geen Markdown, dus de tekst wordt verstuurd zoals getypt; de eigen opmaakcodes van IRC, zoals vet en kleuren, werken wel. |

Onder **Meer velden**:

| Instelling                               | Wat het doet                                                                                                                                                                                                       |
| ---------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **Bijnaam**                             | Van wie het bericht is. Standaard `OneUptime`. Is de bijnaam bezet, dan probeert het blok hem met een underscore of een cijfer erbij, en daarna met zo'n teken in plaats van de laatste tekens, voor een server die geen langere bijnaam accepteert. |
| **Poort**                                 | De poort van de server. Standaard `6697`, of `6667` als **TLS uitschakelen** aan staat.                                                                                                                                  |
| **TLS uitschakelen**                          | Het blok verbindt via TLS en controleert het certificaat van de server. Zet dit alleen aan voor een server die geen TLS aanbiedt; een eventueel wachtwoord gaat dan onversleuteld over de lijn. Om een certificaat van je eigen certificeringsinstantie te vertrouwen, stelt een zelf gehoste installatie in plaats daarvan `TRUSTED_CA_CERTIFICATES_FILE` in op Docker Compose, of `ssl.trustedCaBundle` op Kubernetes. Elk van beide stelt `NODE_EXTRA_CA_CERTS` in voor OneUptime. |
| **Kanaalsleutel**                          | De sleutel van een kanaal dat er een heeft (modus `+k`).                                                                                                                                                           |
| **Sturen zonder te betreden**                 | Post zonder het kanaal in te gaan, zodat het kanaal het blok niet ziet komen en gaan. Werkt alleen waar het kanaal berichten van buiten accepteert (geen modus `+n`).                                               |
| **Serverwachtwoord**                      | Een wachtwoord dat de server of je bouncer vraagt bij het verbinden.                                                                                                                                              |
| **SASL-gebruikersnaam** en **SASL-wachtwoord**   | Log in op je account op netwerken die SASL gebruiken, zoals Libera.Chat, dat het vereist voor verbindingen vanaf sommige cloud- en VPN-adressen. Vul beide in of geen van beide.                                    |

**Succes** gaat af zodra de server elke regel heeft aangenomen. Het blok controleert dat door de server na de laatste regel om een antwoord op een ping te vragen: een server antwoordt op volgorde, dus een eventuele weigering van het bericht komt eerst. Een bouncer zoals ZNC beantwoordt de ping zelf, dus het blok luistert een seconde langer naar het antwoord van het netwerk erachter.

**Fout** gaat af als de server niet bereikbaar is, de verbinding, de bijnaam, een wachtwoord of het kanaal weigert, of het bericht weigert. Het geeft de reden door, in de eigen woorden van de server als die ze gaf. Een ontbrekende **IRC-server**, **Kanaal** of **Berichttekst**, of een instelling die nooit zou kunnen werken, stopt de uitvoering daarentegen.

Elke uitvoering van het blok is een eigen verbinding, en IRC-netwerken beperken hoe vaak één adres mag verbinden: een golf berichten kan worden geweigerd met een reden zoals "Reconnecting too fast", en neemt **Fout** zoals elke andere weigering. Voor een workflow die vele keren per minuut kan afgaan, bundel je wat hij te zeggen heeft in één bericht, of stuur je het via een eigen server.

Bewaar de wachtwoorden in [geheime globale variabelen](/docs/workflows/variables#globale-variabelen) en gebruik de variabele in de instelling; ze zijn hoe dan ook verborgen in de logboeken van uitvoeringen. Verbindingen naar loopback- (`localhost`, `127.0.0.1`), link-local- en cloudmetadata-adressen worden geweigerd. In OneUptime Cloud wordt ook een server op een privénetwerkadres, of een naam die daarnaar verwijst, geweigerd. Zelf gehoste installaties kunnen een IRC-server op hun eigen netwerk bereiken, tenzij `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` op `true` staat.

## Mattermost

Post een bericht in een Mattermost-kanaal via een inkomende webhook, in Mattermost Cloud of op een eigen server.

| Instelling                          | Wat het doet                                                                                                                                                                                                                                                                       |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Mattermost-webhook-URL voor inkomende berichten** | De webhook waarlangs je post, zoals Mattermost hem toont onder Integrations, Incoming Webhooks: het adres van de server, dan `/hooks/` en de ID van de webhook. De handleiding van Mattermost laat zien hoe je [er een maakt](https://docs.mattermost.com/developers/integrate/webhooks/incoming). |
| **Berichttekst**                    | De tekst om te versturen. Die wordt verstuurd precies zoals je hem typt, en Mattermost begrijpt Markdown: `**bold**`, `_italic_`, links, tabellen en emoji zoals `:rotating_light:`. Een Mattermost-bericht bevat hooguit 16.383 tekens: een langer bericht wordt ingekort tot het past en eindigt met "… (truncated — see OneUptime for the full text)". |

Onder **Meer velden**:

| Instelling   | Wat het doet                                                                                                                                                                                                  |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Kanaal**  | Post ergens anders dan in het eigen kanaal van de webhook: de naam van het kanaal zoals die in de URL staat, bijvoorbeeld `town-square`, of `@` en een gebruikersnaam voor een direct bericht. Een webhook die aan zijn kanaal is gebonden, weigert elk ander kanaal. |
| **Gebruikersnaam** | De naam waaronder je post. Mattermost gebruikt hem alleen waar een systeembeheerder integraties gebruikersnamen laat overschrijven.                                                                           |
| **Pictogram-URL** | De afbeelding waarmee je post, een `https`-adres. Mattermost gebruikt die alleen waar een systeembeheerder integraties profielfoto's laat overschrijven.                                                      |

**Succes** gaat af als Mattermost het bericht aannam. **Fout** gaat af als de server niet bereikbaar is of Mattermost het bericht weigert, en geeft de reden van Mattermost door. Een ontbrekende **Mattermost-webhook-URL voor inkomende berichten** of **Berichttekst**, een URL die niet van een inkomende webhook is, of een instelling die nooit zou kunnen werken, stopt de uitvoering daarentegen.

Bewaar de webhook-URL in een [geheime globale variabele](/docs/workflows/variables#globale-variabelen): iedereen die hem heeft, kan in het kanaal posten. Hij is hoe dan ook verborgen in de logboeken van uitvoeringen. Het bericht gaat vanuit OneUptime de deur uit, en een omleiding wordt niet gevolgd. Een webhook op een loopback- (`localhost`, `127.0.0.1`), link-local- of cloudmetadata-adres wordt geweigerd, en een webhook op een privénetwerkadres ook, tenzij een beheerder van een zelf gehoste installatie dat toestaat met `ALLOW_PRIVATE_NETWORK_WEBHOOKS` of `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`. Zie [Toegang tot privénetwerk](/docs/self-hosted/private-network-access).

## Email

Stuur een e-mail via een SMTP-server die je in het blok invult. Het blok heet **E-mail versturen**.

| Instelling                              | Wat het doet                                                                                          |
| --------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| **E-mail van**                          | De afzender, bijvoorbeeld `Alerts <alerts@company.com>`.                                              |
| **E-mail van ontvanger**                            | Het adres van de ontvanger. Scheid meerdere adressen met komma's of puntkomma's.                      |
| **Onderwerp**                             | De onderwerpregel.                                                                                    |
| **E-mailtekst**                          | Het bericht, verstuurd als HTML.                                                                      |
| **SMTP-host** en **SMTP-poort**          | De mailserver om mee te verbinden.                                                                    |
| **SMTP-gebruikersnaam** en **SMTP-wachtwoord**  | Optioneel. Vul beide in of geen van beide.                                                            |
| **Impliciete TLS gebruiken**                    | Zet aan voor impliciete TLS, meestal op poort 465. Laat uit voor STARTTLS, meestal op poort 587.     |

**Succes** gaat af als de SMTP-server het bericht aannam. **Fout** gaat af als de SMTP-host wordt geweigerd, de server niet bereikbaar is of het bericht weigert, en geeft de foutmelding door. Een ontbrekende **E-mail van ontvanger**, **E-mail van**, **SMTP-host** of **SMTP-poort** stopt de uitvoering daarentegen.

Het blok verbindt rechtstreeks met de server in zijn instellingen. Het gebruikt niet de [SMTP](/docs/emails/smtp)-instellingen van je project of de eigen mailserver van OneUptime, en de e-mails die het verstuurt, verschijnen niet in de meldingslogboeken. Bekijk de [Uitvoeringen](/docs/workflows/runs-and-logs) van de workflow om te controleren wat het deed.

Verbindingen naar loopback- (`localhost`, `127.0.0.1`), link-local- en cloudmetadata-adressen worden geweigerd. In OneUptime Cloud wordt ook een SMTP-host op een privénetwerkadres, of een naam die daarnaar verwijst, geweigerd. Zelf gehoste installaties kunnen een mailserver op hun eigen netwerk bereiken, tenzij `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` op `true` staat. Een geweigerde host neemt de uitgang **Fout**, en er wordt niets verstuurd.

## Paging

Roep mensen op vanuit een workflow: ieder krijgt een telefoontje, een sms, een pushmelding of een e-mail, zoals de eigen "Hoe ik bereikbaar ben" zegt, totdat iemand bevestigt. Er is een blok voor elke manier om te zeggen wie wordt opgeroepen. Zoek in het paneel **Component toevoegen** naar `page`.

| Blok                        | Wie het oproept |
| --------------------------- | --------------- |
| **Gebruikers oproepen**              | De mensen die je noemt. |
| **Een team oproepen**             | Elk lid van een team. |
| **Wie bereikbaar is oproepen** | Wie in een bereikbaarheidsrooster dienst heeft op het moment dat het blok draait. |
| **Een bereikbaarheidsbeleid starten**  | Een bereikbaarheidsbeleid, dat oproept via zijn escalatieregels en zich herhaalt zoals het is ingesteld. |

De eerste drie roepen iedereen die ze noemen tegelijk op, en daarna niemand meer. Gebruik voor escalatie **Een bereikbaarheidsbeleid starten**.

Om alleen op te roepen wanneer iets waar is, zet je [If / Else](#conditions) vóór het blok en verbind je de uitgang die moet oproepen ermee. Met meer dan twee wegen neemt [Switch / Case](#switch-case) een pad voor elke waarde, en elk pad kan iemand anders oproepen.

```mermaid title="Roep op wie dienst heeft, maar alleen bij kritieke incidenten"
flowchart TB
    trigger["Bij aanmaken: Incident"] -->|"Succes"| check["Als / Anders"]
    check -->|"Ja"| page["Wie bereikbaar is oproepen"]
```

Als je een workflow maakt, hebben de sjablonen onder **Bereikbaarheid** deze klaarstaan, en een die met **Keuze / Geval** op ernst oproept. Het dialoogvenster **Een workflow maken** vraagt voor elk oproepblok van een sjabloon wie het oproept, zodat de workflow opent met die keuzes al gemaakt. Een oproepblok dat je in de Bouwer toevoegt, zegt **Click to set up** tot je kiest wie het oproept.

| Instelling | Wat het doet |
| ---------- | ------------ |
| **Gebruikers**, **Teams**, **Bereikbaarheidsroosters** of **Bereikbaarheidsbeleid** | Wie wordt opgeroepen: elk blok heeft de instelling die bij zijn naam hoort. Kies op naam, of druk op **{ }** aan het eind van de rij om een waarde uit een eerder blok toe te voegen. Een waarde kan één ID of meerdere bevatten en, bij **Gebruikers**, een e-mailadres. |
| **Oproep gaat over** | Waar de oproep over gaat: **Een nieuwe waarschuwing**, **Een incident** of **Een waarschuwing**. De oproep bevestigen bevestigt dat ook. |
| **Titel** en **Bericht** | Voor een nieuwe waarschuwing. OneUptime maakt er een waarschuwing van, en die blijft tussen je waarschuwingen staan zoals elke andere. |
| **Incident-ID** of **Waarschuwings-ID** | Voor een incident of een waarschuwing die er al is, meestal die waarmee de workflow begon: `{{local.components.incident-on-create-1.returnValues.model._id}}`. |
| **Oproepen als** | Voor een incident of een waarschuwing die er al is, onder **Meer velden**. **Ontvangers** nemen het op zich. **Waarnemers** worden op de hoogte gehouden terwijl anderen reageren: hun oproep bevestigen zegt alleen dat ze die gezien hebben, en het incident of de waarschuwing wordt niet bevestigd. |
| **Ernst** | Voor een nieuwe waarschuwing, onder **Meer velden**. Die bepaalt welke stappen in "Hoe ik bereikbaar ben" van ieder persoon hem of haar oproepen. Leeg gelaten is het de ernstigste van het project. |

Een blok dat wordt toegevoegd aan een workflow die met een incident of een waarschuwing begint, is al ingesteld om over dat record op te roepen, zodat het alleen nog vraagt wie wordt opgeroepen.

**Succes** draait zodra ten minste één persoon is opgeroepen, of één beleid is gestart. **Fout** draait wanneer niemand is opgeroepen, en de waarde **Fout** van het blok zegt waarom, bijvoorbeeld dat niemand in het rooster dienst heeft. **Samenvatting** zegt in één zin wie is opgeroepen en wie is overgeslagen, klaar om in een kanaal te plaatsen, en **Opgeroepen gebruikers** somt de opgeroepen mensen op.

Iemand die afwezig is, wordt niet opgeroepen: in plaats daarvan wordt opgeroepen wie de override van die persoon als vervanger noemt. Iemand die er al door een bereikbaarheidsbeleid of een andere oproep over wordt opgeroepen, wordt niet opnieuw opgeroepen en staat toch bij **Opgeroepen gebruikers**: eindigt die oproep zonder antwoord van diegene, dan roept de oproep van het blok diegene zelf op. Een oproep noemt hoogstens 100 personen, teams en roosters. Zie [Hoe iedere persoon wordt bereikt](/docs/on-call/escalation-rules#hoe-iedere-persoon-wordt-bereikt).

Een oproep zonder bereikbaarheidsbeleid erachter staat tussen de uitvoeringen van het beleid als **Directe oproep**: in de bereikbaarheidslogboeken van het incident of de waarschuwing, in de feed en het Slack- of Microsoft Teams-kanaal daarvan, en in de logboeken van elke opgeroepen persoon. Hij blijft 30 minuten open, en daarna zolang er nog oproepen uitgaan. Heeft tegen die tijd niemand bevestigd, dan eindigt hij zonder iemand anders op te roepen.

> [!WARNING]
> **Workflow uitvoeren** roept mensen echt op, of de workflow nu aan of uit staat, en **Run just this step** ook. Vul jezelf in terwijl je test.

## Custom Code

Voer een paar regels JavaScript uit als de andere blokken niet kunnen wat je nodig hebt. Het blok heet **Eigen JavaScript uitvoeren**.

| Instelling          | Wat het doet                                                                                                                         |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| **JavaScript-code** | Je code. Wat die met `return` teruggeeft, wordt de **Waarde** van het blok. Ze kan `await` gebruiken.                                |
| **Argumenten**       | Een JSON-object met waarden voor de code, die ze leest als `args`. Zet hier variabelen en waarden uit eerdere blokken in; de code zelf kan ze niet lezen. |

```json title="Argumenten"
{ "title": "{{local.components.incident-on-create-1.returnValues.model.title}}" }
```

```javascript title="JavaScript-code"
const words = args.title.split(" ");

return {
  shortTitle: words.slice(0, 5).join(" "),
  wordCount: words.length,
};
```

Een later blok leest de korte titel als `{{local.components.javascript-1.returnValues.returnValue.shortTitle}}`.

De code draait in een sandbox met `args`, `console.log` (geschreven naar het logboek van de uitvoering), `axios` voor HTTP-verzoeken, `crypto` en `sleep`. Ze heeft geen bestandssysteem en geen proces, en haar verzoeken vallen onder dezelfde adresregels als het API-blok. Ze heeft standaard 5 seconden; een zelf gehoste installatie wijzigt dat met `WORKFLOW_SCRIPT_TIMEOUT_IN_MS`. De taal zelf is volledig, op [wat met opzet is weggelaten](/docs/monitor/custom-code-monitor#modules-die-in-het-script-beschikbaar-zijn) na.

**Succes** gaat af met de teruggegeven **Waarde**, en **Fout** als de code een fout gooit of door haar tijd heen is, met de melding in **Fout**. Gebruik voor zwaardere scripts een [Runbook](/docs/runbooks/index).

## Check With JavaScript

Voer een paar regels JavaScript uit en neem dan **Ja** of **Nee**, afhankelijk van wat ze teruggeven: een [Custom Code](#custom-code)-blok met een [If / Else](#conditions) erna, in één blok. Gebruik het als één vergelijking niet genoeg is om te beslissen, bijvoorbeeld om te lezen wat een ander hulpmiddel stuurde en over te slaan waar de workflow af moet blijven.

| Instelling          | Wat het doet |
| ------------------- | ------------ |
| **JavaScript-code** | Je code. `return true` neemt **Ja**. Om ook waarden door te geven, geef je een object terug met `proceed: true`, de waarden en een `reason`. |
| **Argumenten**       | Een JSON-object met waarden voor de code, die ze leest als `args`, zoals bij **Eigen JavaScript uitvoeren**. |

```javascript title="JavaScript-code"
if (args.environment !== "production") {
  return { proceed: false, reason: "Not production, so nothing was sent." };
}

return { proceed: true, title: args.title.toUpperCase() };
```

Alleen `true`, of een object waarvan `proceed` `true` is, neemt **Ja**: al het andere neemt **Nee**, zelfs een getal of een tekst. Het blok geeft **Waarde** terug, wat de code teruggaf, dat een later blok leest als `{{local.components.javascript-check-1.returnValues.returnValue.title}}`, en **Reden**, de `reason` van de code of wat ze teruggaf, in één zin, die het tabblad **Stappen** van de uitvoering naast de genomen uitgang toont.

De code draait zoals **Eigen JavaScript uitvoeren** haar draait: in dezelfde sandbox, met dezelfde `args`, `console.log` en `axios`, en met dezelfde tijdslimiet. Als ze een fout gooit of door haar tijd heen is, neemt het blok **Fout**.

## JSON

Zet tekst om naar JSON en terug, of combineer twee JSON-objecten.

| Blok             | Neemt                                    | Geeft terug                                                                                                |
| ---------------- | ---------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| **JSON naar tekst** | **JSON**, een object                     | **Tekst**: het object als string. Handig als het volgende blok tekst verwacht.                              |
| **Tekst naar JSON** | **Tekst**, dat meerdere regels mag hebben | **JSON**: het geparste object, zodat je de velden ervan kunt lezen. Gebruik het op JSON die als tekst binnenkwam. |
| **JSON samenvoegen**   | **JSON 1** en **JSON 2**                 | **JSON**: één object met de sleutels van beide. Hebben beide een sleutel, dan wint **JSON 2**.             |

**Tekst naar JSON** neemt **Fout** als de tekst geen JSON is. Een ontbrekende invoer, of een invoer van **JSON samenvoegen** die geen object is, stopt de uitvoering.

## Conditions

Vertak op basis van een vergelijking. In het paneel **Component toevoegen** heet dit blok **Als / Anders**, onder **Populair**. Om tussen meer dan twee paden te kiezen, gebruik je [Switch / Case](#switch-case).

De instellingen lezen als een zin: **Als** *waarde om te controleren* *vergelijking* *waarde om mee te vergelijken*, ga verder op **Ja**, anders op **Nee**. Onder de instellingen wordt de voorwaarde in woorden teruggelezen, zodat je ziet dat ze zegt wat je bedoelt. Op het canvas toont het blok de voorwaarde ook, bijvoorbeeld *Als environment is equal to “production”*.

| Instelling         | Wat het doet                                                                                                                             |
| ------------------ | ---------------------------------------------------------------------------------------------------------------------------------------- |
| **Te controleren waarde** | Meestal een waarde uit een eerder blok. Druk op **{ }** in het vak om er een te kiezen, of typ `{{`.                                     |
| **Vergelijking**     | Hoe te vergelijken, in woorden. De vergelijkingen staan hieronder.                                                                       |
| **Vergelijken met**   | Waarmee te vergelijken, op dezelfde manier getypt of gekozen. **is leeg**, **is niet leeg**, **is waar** en **is onwaar** gebruiken het niet. |
| **Vergelijken als**     | Ingeklapt onder de vergelijking: **Tekst**, **Nummer** of **Waar / Onwaar**. Kies **Tekst** om datums als `2026-10-01` te ordenen, of **Nummer** om `200` en `200.0` gelijk te maken. |

De vergelijkingen:

- **is gelijk aan** en **is niet gelijk aan**;
- voor tekst: **bevat**, **bevat niet**, **begint met** en **eindigt met**;
- voor getallen: **is groter dan**, **is groter dan of gelijk aan**, **is kleiner dan** en **is kleiner dan of gelijk aan**;
- **is leeg** en **is niet leeg**, die controleren of de waarde er überhaupt is;
- **is waar** en **is onwaar**.

De getalvergelijkingen vergelijken getallen en de tekstvergelijkingen vergelijken tekst, dus je hebt **Vergelijken als** zelden nodig. Hoe de waarden worden vergeleken:

- Als tekst tellen hoofdletters: `Error` is niet `error`.
- Als getallen telt tekst die geen getal is als `0`. De instellingen wijzen op zo'n getypte waarde.
- Als waar of onwaar telt alleen `true` als waar.
- Aan **is leeg** wordt voldaan door helemaal niets, lege tekst, een lege lijst of een leeg object, of een waarde die het eerdere blok niet had, zoals een veld dat de webhook niet stuurde. `0` en `false` zijn waarden, dus die zijn niet leeg.

**Ja** draait als aan de voorwaarde wordt voldaan en **Nee** als dat niet zo is. Blokken die zijn ingesteld voordat de instellingen deze namen hadden, draaien precies zoals voorheen. Eén oude keuze wordt niet meer aangeboden: een waarde vergelijken als **Null** of **Ongedefinieerd**, wat negeerde wat de waarde bevatte. Een blok dat die nog gebruikt, zegt dat als je het opent; kies **is leeg** om op een ontbrekende waarde te controleren.

## Switch / Case

Neem afhankelijk van een waarde een van meerdere paden. In het paneel **Component toevoegen** heet dit blok **Keuze / Geval**, onder **Populair**.

Het vergelijkt één waarde om de beurt met elk van zijn gevallen, van boven af, en gaat verder via het eerste geval dat overeenkomt, of via **Standaard** als geen enkel geval overeenkomt. Er draait maar één pad: een waarde die met twee gevallen overeenkomt, neemt het eerste daarvan.

| Instelling         | Wat het doet |
| ------------------ | ------------ |
| **Te controleren waarde** | De waarde waarmee elk geval wordt vergeleken, meestal uit een eerder blok. Druk op **{ }** in het vak om er een te kiezen, of typ `{{`. |
| **Gevallen**          | Een vergelijking en een waarde voor elk pad, van boven af gecontroleerd. Druk op **Geval toevoegen** voor nog een, en sleep een geval aan zijn greep om het te verplaatsen. Een blok bevat maximaal 25 gevallen. |

Elk geval is een uitgang op het canvas, genoemd naar zijn waarde: een geval dat vraagt **is gelijk aan** `production` is de uitgang *production*, en een geval dat vraagt **is groter dan** `500` is *is greater than 500*. **Standaard** is altijd de laatste uitgang. Verbind elke uitgang met wat daarna moet draaien.

Een geval komt precies overeen wanneer een [If / Else](#conditions) met dezelfde vergelijking en waarde **Ja** zou nemen: de vergelijkingen zijn dezelfde, en de waarden worden op dezelfde manier vergeleken. **Vergelijken als** is ingeklapt onder de gevallen, met een keuze voor elk geval.

Als je een geval verwijdert dat een verbinding heeft, zeggen de instellingen naar welke blokken het leidde, en **Terugzetten** zet het geval terug. Opslaan verwijdert de verbinding samen met het geval. De controles van de Bouwer wijzen op een geval waarmee niets is verbonden, en op een geval dat nooit wordt gekozen omdat een geval erboven hetzelfde vraagt.

Een uitvoering die een uitgang neemt waarmee niets is verbonden, **Standaard** inbegrepen, eindigt daar zonder fout. Het tabblad **Stappen** van de uitvoering zegt welk geval overeenkwam en waarom, bijvoorbeeld *Case 2 matched: the value is equal to “staging”. Case 1 did not.*

## Sleep

Pauzeer de uitvoering vóór het volgende blok, om een ander systeem even tijd te geven of om later op te volgen.

**Dagen**, **Uren**, **Minuten** en **Seconden** worden bij elkaar opgeteld. De langste wachttijd is 30 dagen: een langere wordt ingekort tot 30 dagen, en het logboek van de uitvoering zegt dat.

Tijdens het wachten wordt de uitvoering opzijgezet met de status **Wachten** en weer opgepakt als de tijd om is, dus een lange wachttijd houdt niets op. Een uitvoering waarvan de workflow intussen is uitgezet of gearchiveerd, wordt bij het ontwaken geannuleerd. Een testrun, gestart terwijl de workflow uit stond, wordt niet geannuleerd omdat hij uit staat.

## Log

Schrijf een waarde naar het logboek van de uitvoering. Het verandert verder niets, wat het de makkelijkste manier maakt om te zien wat een waarde bevatte.

**Waarde** is wat er geschreven moet worden. Die mag meerdere regels hebben en waarden uit eerdere blokken bevatten, zoals `{{local.components.webhook-1.returnValues.request-body}}`. Het blok neemt **Uitgaand** als het klaar is.

## Execute Workflow

Start een andere workflow van hetzelfde project. Je workflow gaat door zonder te wachten tot de andere klaar is.

| Instelling    | Wat het doet                                                                                                                              |
| ------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| **Workflow**  | De workflow om te starten. Die moet ingeschakeld zijn en, om argumenten te ontvangen, een **Handmatig**-trigger hebben.                      |
| **Argumenten** | JSON om door te geven. De Manual-trigger van de andere workflow geeft elke sleutel door als eigen waarde: met `{"customerId": "42"}` leest die `{{local.components.manual-1.returnValues.customerId}}`. |

**Uitgaand** gaat af zodra de andere workflow in de wachtrij staat. **Fout** gaat af als dat niet lukt: hij wordt niet gevonden, staat uit of is gearchiveerd, of hem starten zou een lus maken.

Gebruik het om gemeenschappelijke logica te delen: bouw één keer een workflow «posten in het incidentkanaal» en start die vanuit elke workflow die hem nodig heeft. Een keten van workflows die elkaar starten, kan niet bij zichzelf terugkomen en is hooguit 10 diep. Zie [Configuratie en veiligheid](/docs/workflows/configuration#limiet-op-het-aanroepen-van-andere-workflows).

## Get Files From Markdown

Leest de afbeeldingen die de Markdown van een record toont, zoals de schermafbeeldingen die iemand in de beschrijving van een incident, een aangepast Markdown-veld of een notitie plakte, met de naam, het type en de gegevens van elke afbeelding. Gebruik het om de afbeeldingen aan een e-mail toe te voegen, zodat ze staan waar de Markdown ze zet.

| Instelling | Wat het doet |
| --- | --- |
| **Recordtype** | Het soort record waarvan de Markdown de afbeeldingen toont: een incident, een openbare of interne notitie van een incident, een waarschuwing, een onderhoudsgebeurtenis en meer. |
| **Record-ID** | Het record dat gelezen wordt, meestal het record waarmee de workflow begon, zoals `{{local.components.incident-on-create-1.returnValues.model._id}}`. |

| Uitgang | Wanneer |
| --- | --- |
| **Succes** | Het record is gelezen, of het nu afbeeldingen toont of niet. |
| **Fout** | Het record kon niet gelezen worden: het bestaat niet, of de workflow mag het niet lezen. **Fout** zegt waarom. |

Het geeft terug:

- **Bestanden**: elke afbeelding, in de volgorde waarin het record haar toont, met:
  - `name`: de naam van het bestand, zoals het is geüpload;
  - `mimeType`: het type, zoals `image/png` of `image/jpeg`;
  - `sizeInBytes`: de grootte in bytes;
  - `base64`: de gegevens van de afbeelding;
  - `contentId`: een ID voor de afbeelding in een HTML-e-mail (`<img src="cid:...">`), hetzelfde voor dezelfde afbeelding, welk record haar ook toont;
  - `urls`: elk adres waarmee de Markdown haar toont;
  - `fields`: de velden die haar tonen, zoals `description` of de naam van een aangepast veld.
- **Aantal**: hoeveel afbeeldingen **Bestanden** bevat.
- **Weggelaten**: de bestanden die de Markdown toont maar die niet in **Bestanden** staan, elk met zijn `name`, `urls`, `fields`, een `reason` en een `message` die zegt waarom.

**Bestanden** bevat de gegevens van de afbeeldingen, dus het logboek van de run verbergt het en toont in plaats daarvan **Aantal** en **Weggelaten**. Een later blok dat de afbeeldingen krijgt, toont ze ook verborgen, in wat het ontving en in wat het teruggaf (zie [Uitvoeringen](/docs/workflows/runs-and-logs#het-tabblad-stappen)).

### Welke afbeeldingen het afgeeft

Het blok leest het record zoals een Find One-blok dat doet, als de workflow: in het eigen project van de workflow, nooit een privé-incident, -waarschuwing of -episode, en alleen wat de rechten van de workflow laten lezen. Een record dat het niet mag lezen neemt **Fout**, net als een record dat niet bestaat.

Het geeft alleen af:

- afbeeldingen die de Markdown-velden van het record tonen, zoals de beschrijving van een incident, de hoofdoorzaak, de postmortem en de herstelnotities, en zijn aangepaste Markdown-velden. Een aangepast tekstveld is geen Markdown, dus een adres dat erin staat wordt niet gelezen;
- afbeeldingen die in het eigen project van het record zijn geüpload. Een adres dat uit een record van een ander project is gekopieerd, staat onder **Weggelaten** als niet gevonden;
- afbeeldingen: PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF, HEIC en ICO, elk gecontroleerd op wat het bestand bevat en op het type. Een SVG kan script bevatten, dus die wordt weggelaten, net als een bestand dat alleen beweert een afbeelding te zijn;
- tot 20 afbeeldingen, en 10 MB in totaal. Wat over een grens gaat, staat onder **Weggelaten**, met de reden.

Het kan geen bestanden opsommen en er geen via het adres lezen: het leest alleen wat het record toont.

### Voorbeeld: ingesloten afbeeldingen in een e-mail via Microsoft Graph

Deze workflow mailt elk nieuw incident via Microsoft Graph, met de schermafbeeldingen uit de beschrijving op de plek waar de beschrijving ze zet.

:::steps
### Een token voor Microsoft Graph krijgen

Registreer een toepassing in Microsoft Entra ID, geef haar de toepassingsmachtiging `Mail.Send` en verleen beheerderstoestemming. Maak dan een [OAuth 2.0-variabele](/docs/workflows/variables#oauth-20-variabelen-tokens-die-zichzelf-vernieuwen) met de naam `GRAPH_TOKEN` voor Microsoft, met het toekenningstype **Client Credentials** en het bereik `https://graph.microsoft.com/.default`.

### Bij een nieuw incident beginnen

Voeg de trigger **Bij aanmaken: Incident** toe en geef zijn **Titel** en **Beschrijving** door.

### De afbeeldingen van het incident lezen

Voeg **Bestanden uit Markdown ophalen** toe na de trigger. Zet **Recordtype** op **Incident** en **Record-ID** op `{{local.components.incident-on-create-1.returnValues.model._id}}`.

### Het bericht opbouwen

Voeg **Eigen JavaScript uitvoeren** toe aan zijn uitgang **Succes**, met deze **Argumenten**:

```json title="Argumenten"
{
  "subject": "{{local.components.incident-on-create-1.returnValues.model.title}}",
  "description": "{{local.components.incident-on-create-1.returnValues.model.description}}",
  "files": {{local.components.get-files-from-markdown-1.returnValues.files}}
}
```

De code laat elk adres van een afbeelding naar haar bijlage wijzen (`cid:` en haar `contentId`) en voegt de afbeelding ingesloten toe onder hetzelfde ID:

```javascript title="JavaScript-code"
const escapeHtml = (text) =>
  text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");

// The description, a paragraph at a time.
let html = escapeHtml(args.description || "")
  .split(/\n{2,}/)
  .map((paragraph) => `<p>${paragraph}</p>`)
  .join("\n");

const attachments = [];

for (const file of args.files) {
  for (const url of file.urls) {
    html = html.split(url).join(`cid:${file.contentId}`);
  }

  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    contentId: file.contentId,
    isInline: true,
  });
}

// ![alt](cid:...) becomes an <img>, where the Markdown put the image.
html = html.replace(/!\[([^\]]*)\]\((cid:[^)\s]+)\)/g, '<img src="$2" alt="$1">');

return {
  message: {
    subject: args.subject,
    body: { contentType: "HTML", content: html },
    toRecipients: [{ emailAddress: { address: "oncall@example.com" } }],
    attachments: attachments,
  },
  saveToSentItems: false,
};
```

### Versturen met Microsoft Graph

Voeg **API-aanroep POST (JSON)** toe aan de uitgang **Succes** van de code:

| Instelling | Waarde |
| --- | --- |
| **URL** | `https://graph.microsoft.com/v1.0/users/alerts@example.com/sendMail` |
| **Aanvraagheaders** | `Authorization`: `Bearer {{global.variables.GRAPH_TOKEN}}` |
| **Verzoeklichaam** | `{{local.components.javascript-1.returnValues.returnValue}}` |

Microsoft Graph antwoordt `202 Accepted`, en het blok neemt **Succes**.
:::

Microsoft Graph neemt in een bericht dat het zo krijgt een bijlage van hoogstens 3 MB aan. Een grotere afbeelding heeft een uploadsessie nodig, of een link in plaats van de afbeelding. De afbeeldingen van een record zijn ook met een API-sleutel te lezen, buiten een workflow om: zie [Afbeeldingen in de Markdown van een record](/docs/api-reference/api-reference#afbeeldingen-in-de-markdown-van-een-record).

## Get Attachments From Record

Leest de bestanden die een record bevat, met de naam, het type en de gegevens van elk bestand: de bijlagen van een notitie, de postmortem-bijlagen van een incident, de bijlagen van een aankondiging en de bestanden in de aangepaste velden **Bestand** en **Meerdere bestanden** van het record. Gebruik het om ze aan een e-mail toe te voegen. Om ook de afbeeldingen toe te voegen die de Markdown van een record toont, voegt u voor hetzelfde record [Bestanden uit Markdown ophalen](#get-files-from-markdown) toe.

| Instelling | Wat het doet |
| --- | --- |
| **Recordtype** | Het soort record dat de bestanden bevat: een incident, een interne of openbare notitie van een incident, een waarschuwing, een onderhoudsgebeurtenis en meer. |
| **Record-ID** | Het record dat gelezen wordt, meestal het record waarmee de workflow begon, zoals `{{local.components.incident-internal-note-on-create-1.returnValues.model._id}}`. |

| Uitgang | Wanneer |
| --- | --- |
| **Succes** | Het record is gelezen, of het nu bestanden bevat of niet. |
| **Fout** | Het record kon niet gelezen worden: het bestaat niet, of de workflow mag het niet lezen. **Fout** zegt waarom. |

Het geeft terug:

- **Bestanden**: elk bestand, eerst de eigen bijlagen van het record, dan zijn aangepaste bestandsvelden in de volgorde waarin ze zijn aangemaakt, met:
  - `name`: de naam van het bestand, zoals het is geüpload;
  - `mimeType`: het type, zoals `application/pdf` of `image/png`;
  - `sizeInBytes`: de grootte in bytes;
  - `base64`: de gegevens van het bestand;
  - `contentId`: een ID voor het bestand in een e-mail, hetzelfde voor hetzelfde bestand, welk record het ook bevat;
  - `fields`: waar het record het bewaart: `attachments`, `postmortemAttachments` of de naam van een aangepast veld.
- **Aantal**: hoeveel bestanden **Bestanden** bevat.
- **Weggelaten**: de bestanden die het record bevat maar die niet in **Bestanden** staan, elk met zijn `name`, `fields`, een `reason` en een `message` die zegt waarom.

**Bestanden** bevat de gegevens van de bestanden, dus het logboek van de run verbergt het en toont in plaats daarvan **Aantal** en **Weggelaten**, en een later blok dat de bestanden krijgt, toont ze ook verborgen.

### Welke bestanden het afgeeft

Het blok leest het record zoals een Find One-blok dat doet, als de workflow: in het eigen project van de workflow, nooit een privé-incident, -waarschuwing of -episode, en alleen wat de rechten van de workflow laten lezen. Een record dat het niet mag lezen neemt **Fout**, net als een record dat niet bestaat. Een rol voor “Uitvoeren als” die incidenten mag lezen maar hun interne notities niet, kan de bijlagen van een notitie niet lezen.

Het geeft alleen af:

- bestanden die het record nu bevat: zijn eigen bijlagen en de bestanden van zijn aangepaste velden **Bestand** en **Meerdere bestanden**. Een aangepast tekstveld wordt niet gelezen. Om de bestanden van de notities van een incident toe te voegen, leest u elke notitie: het blok leest de records onder een ander record niet;
- bestanden van het eigen project van het record. Een bestand van een ander project staat onder **Weggelaten** als niet gevonden;
- documenten, spreadsheets, presentaties, afbeeldingen, tekst- en gegevensbestanden, archieven en pakketopnamen: de soorten bestanden die een aangepast veld **Bestand** accepteert, elk gecontroleerd op wat het bestand bevat en op het type. Een SVG kan script bevatten, dus die wordt weggelaten, net als een bestand dat alleen beweert te zijn wat het type zegt;
- tot 20 bestanden, en 10 MB in totaal, net als bij **Bestanden uit Markdown ophalen**. Wat over een grens gaat, staat onder **Weggelaten**, met de reden.

Het kan geen bestanden opsommen en er geen via het ID lezen: het leest alleen wat het record bevat.

Om de bestanden toe te voegen aan de e-mail via Microsoft Graph uit het [voorbeeld hierboven](#voorbeeld-ingesloten-afbeeldingen-in-een-e-mail-via-microsoft-graph), voegt u **Bijlagen uit record ophalen** toe na **Bestanden uit Markdown ophalen**, voegt u `"attachments": {{local.components.get-attachments-from-record-1.returnValues.files}}` toe aan de **Argumenten** van de code en voegt u elk bestand toe met `isInline: false`:

```javascript title="JavaScript-code"
for (const file of args.attachments) {
  attachments.push({
    "@odata.type": "#microsoft.graph.fileAttachment",
    name: file.name,
    contentType: file.mimeType,
    contentBytes: file.base64,
    isInline: false,
  });
}
```

## Incidenten en waarschuwingen uit andere hulpmiddelen

Houd één incident, of één waarschuwing, bij voor elk probleem dat een ander hulpmiddel je meldt, gekoppeld via het eigen ID dat dat hulpmiddel ervoor heeft. **Incident uit een andere tool** en **Waarschuwing uit een andere tool** vormen de basis van de sjablonen voor Zabbix, Huntress, Jira en Dynamics 365, en ze werken voor elk hulpmiddel dat de [Webhook-trigger](/docs/workflows/triggers#webhook) van een workflow kan aanroepen. In het paneel **Component toevoegen** staan ze onder **Uit andere tools**.

Elke uitvoering geeft het blok één gebeurtenis: **Wat er gebeurde**, en **Externe ID**, het ID van het probleem in het hulpmiddel. Het blok zoekt het record dat dat ID bewaart, en doet wat **Wat er gebeurde** zegt:

| What Happened | Wat het blok doet |
| ------------- | ----------------- |
| `open`, `problem`, `firing`, `triggered` of `created` | Opent een incident, of maakt een waarschuwing, uit **Titel**, **Beschrijving** en **Ernst**, tenzij een record het ID al bewaart. |
| `acknowledge` of `acknowledged` | Zet het record op je eerste bevestigde toestand, met **Notitie** als reden in de geschiedenis ervan. |
| `resolve`, `resolved`, `recovery`, `ok` of `closed` | Zet het record op je eerste opgeloste toestand, met **Notitie** als reden in de geschiedenis ervan. |
| `note`, `update` of `comment` | Voegt **Notitie** als privénotitie aan het record toe. |
| De naam van een van je toestanden | Zet het record op die toestand. Schrijf `state:` voor een naam die een van deze woorden is, zoals `state: Open`. |

| Uitgang | Wanneer |
| ------- | ------- |
| **Geopend**, of **Aangemaakt** op het blok voor waarschuwingen | Het opende een nieuw record. Sluit hier een oproepblok aan, zodat alleen een nieuw probleem iemand oproept. |
| **Bijgewerkt** | Het zette het record op een andere toestand, of voegde de notitie toe. |
| **Ongewijzigd** | Er was niets te doen: geen record bewaart het ID, het record staat al op die toestand of verder, of **Wat er gebeurde** is leeg. |
| **Fout** | Het kon het record niet lezen of wijzigen. Is hier niets aangesloten, dan mislukt de uitvoering. |

Een record gaat alleen maar vooruit, en een opgelost record helemaal niet meer, zodat geen van beide hulpmiddelen ongedaan maakt wat het andere deed. Het bewaart het ID in een aangepast veld, `externalId`, tenzij **Veld voor externe ID** een ander noemt, en alleen dat veld wordt geschreven, zodat de andere aangepaste velden van het record hun waarde houden. Voor een ID dat een record bewaart, wordt nooit opnieuw iets geopend, ook niet als dat record is opgelost: gebruik een ID dat voor elk probleem nieuw is, zoals een Zabbix-gebeurtenis-ID of een Huntress-rapportnummer. Om in plaats daarvan op een record te handelen via zijn eigen ID, zoals de Jira-sjablonen doen met het ID dat de labels van een issue dragen, zet je het in **Incident-ID** of **Waarschuwings-ID**.

**Ernst** noemt een van je ernstniveaus bij naam of ID, ongeacht hoofdletters, of bij de plaats die het tussen de andere inneemt: `most severe`, `middle` of `least severe`. Zo worden de eigen niveaus van een hulpmiddel verdeeld over de ernstniveaus die je zelf hebt benoemd. Leeg gelaten, of als het er geen noemt, is het je ernstigste, en het logboek van de uitvoering zegt dat. Een nieuw incident blijft van je statuspagina's af, en hun abonnees horen er niets over, omdat de tekst van een ander hulpmiddel voor de gebruikers van dat hulpmiddel is geschreven: zet **Op statuspagina's tonen** aan om het te tonen.

Onder **Meer velden** is **Reden** de reden in de geschiedenis van het record als het van toestand verandert, en wordt **Notitie** dan ernaast toegevoegd als privénotitie, voor een hulpmiddel dat iets zegt als het bevestigt of oplost. **Aangepaste velden** geeft een nieuw record meer aangepaste velden, als JSON-object, **Labels** de ID's van zijn labels, gescheiden door komma's, en **Getroffen resources** de resources waar het over gaat, zoals bij **Incident aanmaken (één record)**. **Notitie in plaats van oplossen** voegt de notitie toe en laat het oplossen van het record aan je team over. Het blok geeft **Samenvatting** terug, wat het deed in één zin, en het record, zodat een later blok zijn ID leest als `{{local.components.incident-from-another-tool-1.returnValues.record._id}}`.

## Zabbix

Bevestig of sluit een probleem in Zabbix, of voeg er een bericht aan toe, via de API van Zabbix. Het blok heet **Zabbix-probleem bijwerken**, en de [Zabbix-sjablonen](/docs/integrations/zabbix) sturen er wat er in OneUptime gebeurt mee terug naar Zabbix.

| Instelling | Wat het doet |
| ---------- | ------------ |
| **Zabbix-URL** | Het adres waarop je Zabbix opent, zoals `https://zabbix.example.com`. Verzoeken gaan naar zijn `api_jsonrpc.php`. |
| **API-token** | Een API-token van een Zabbix-gebruiker die problemen mag bevestigen, becommentariëren en sluiten. Bewaar het in een geheime variabele. |
| **Gebeurtenis-ID** | Het gebeurtenis-ID van het probleem, meestal het ID dat een incident of een waarschuwing in zijn aangepaste velden bewaart. |
| **Wat te doen** | `acknowledge`, `close` of `message`. Leeg gelaten wordt Zabbix niet bijgewerkt. |
| **Bericht** | Wat Zabbix bij het probleem bewaart, hooguit 2.048 tekens: een langer bericht wordt ingekort. |
| **Zabbix 6.0** | Onder **Meer velden**. Zabbix 6.0 leest het token uit de body van het verzoek, niet uit de header `Authorization`: zet dit ervoor aan, en weer uit als je upgradet, want Zabbix 7.2 en later weigeren een token in de body. |

Om te bevestigen of te sluiten, leest het blok eerst het probleem. Een probleem dat Zabbix al heeft opgelost, of al heeft bevestigd als dat alles is wat je vraagt, blijft zoals het is, en het blok neemt **Ongewijzigd**, net als bij een probleem dat Zabbix niet heeft of dat de gebruiker van het token niet kan zien. Een probleem waarvan de trigger niet toestaat dat problemen met de hand worden gesloten, wordt in plaats daarvan bevestigd, en het bericht ervan zegt dat het open blijft tot Zabbix het ziet herstellen.

**Bijgewerkt** gaat af als Zabbix de update heeft aangenomen, en **Fout** als Zabbix niet bereikbaar was of de update weigerde, met de reden van Zabbix: Zabbix beantwoordt een geweigerd verzoek met een successtatus, dus leest het blok wat Zabbix antwoordde in plaats van de status. Het geeft **Samenvatting** terug, wat het deed in één zin.

## OpenStack

### Propose an OpenStack fix

Vraagt een persoon één wijziging goed te keuren in de OpenStack-cloud waar een waarschuwing of incident over gaat. Het voert de wijziging nooit zelf door. De fix wacht op de waarschuwing of het incident, en in de kanalen waarin hij post, net als een fix die OneUptime AI voorstelt, wat de fixmodus van de cloud ook is. Een workflow kan niet goedkeuren wat hij voorstelt.

Het heeft geen AI-model nodig en volgt dezelfde regels als een fix die OneUptime AI voorstelt: het opdrachtbeleid, de schrijfdoelen en beschermde doelen van de agent, en de leesactie van de agent naar wat de wijziging raakt. Een evacuatie van een host die nog draait, of een die de agent niet volledig kan lezen, wordt niet voorgesteld.

| Instelling | Wat het doet |
| ---------- | ------------ |
| **Waarschuwings-ID** | De waarschuwing waarvoor de fix is, meestal de ID die je trigger teruggaf. Vul dit of **Incident-ID** in, en de cloud komt uit wat het record is gekoppeld aan. |
| **Incident-ID** | Het incident waarvoor de fix is, meestal de ID die je trigger teruggaf. Vul dit of **Waarschuwings-ID** in. |
| **Opdracht** | De wijziging die je voorstelt, in de ene schrijfwijze die OneUptime accepteert. Zie [de wijzigingen die een fix kan doorvoeren](/docs/telemetry/openstack#fixes). Het kan waarden uit eerdere blokken gebruiken en wordt gelezen nadat die zijn ingevuld. |
| **Waarom** | Wat de persoon die goedkeurt als eerste leest. Leeg gelaten staat er welke workflow erom vroeg. |
| **OpenStack-cloud-ID** | Onder **Meer velden**. Alleen voor een record dat aan meer dan één cloud is gekoppeld, of aan geen enkele. |

Het geeft **Voorstel-ID** terug (de fix die op goedkeuring wacht), **Niveau** (Veilig of Riskanter, zoals OneUptime de opdracht leest) en **Wacht al** (waar wanneer dezelfde wijziging op die cloud al wachtte, zodat er geen tweede is toegevoegd).

**Succes** gaat af zodra een persoon is gevraagd, zonder op het antwoord te wachten. **Fout** gaat af wanneer er niets is voorgesteld, met de reden in **Fout**: de opdracht wordt geweigerd, fixes zijn op die cloud nog niet toegestaan, of de workflows van een project hebben het afgelopen uur 20 fixes voorgesteld.

De template [Voorstellen een falende OpenStack-computeservice uit de scheduling te halen](/docs/workflows/authoring) is een plek om te beginnen.

## OneUptime-datacomponenten

Voor elk soort record in OneUptime (monitoren, incidenten, waarschuwingen, statuspagina's, bereikbaarheidsbeleid en nog veel meer) heeft het paneel **Component toevoegen** deze componenten: klik onder **OneUptime-resources** op het recordtype (**Door alle resources bladeren** bevat de niet-getoonde), of zoek op de naam van het type. Elke titel wordt uit het recordtype gegenereerd, dus de set voor Monitor luidt:

| Component                | Wat het doet                                                                   |
| ------------------------ | ------------------------------------------------------------------------------ |
| **Monitor zoeken (één record)**     | Leest één record dat met de query overeenkomt.                                 |
| **Monitoren zoeken (meerdere records)**   | Leest een lijst records die met de query overeenkomen.                         |
| **Monitor aanmaken (één record)**   | Voegt één record toe vanuit een JSON-object.                                   |
| **Monitoren aanmaken (meerdere records)** | Voegt meerdere records toe vanuit een JSON-array.                              |
| **Monitor bijwerken (één record)**   | Past de schrijfgegevens toe op één overeenkomend record.                       |
| **Monitoren bijwerken (meerdere records)** | Past de schrijfgegevens toe op overeenkomende records, tot **Limiet**.          |
| **Monitor verwijderen (één record)**   | Verwijdert één overeenkomend record.                                           |
| **Monitoren verwijderen (meerdere records)** | Verwijdert overeenkomende records, tot **Limiet**.                              |

Dezelfde set geeft je vier triggers — **Bij aanmaken: Monitor**, **Bij bijwerken: Monitor**, **Bij aanmaken of bijwerken: Monitor** en **Bij verwijderen: Monitor**. Zie [Triggers](/docs/workflows/triggers#oneuptime-gebeurtenistriggers).

Een type biedt alleen de componenten die zijn model toestaat. Een alleen-lezentype heeft de twee Find-componenten en verder niets, dus als je **Monitor verwijderen (één record)** niet in het paneel vindt, staat dat type het niet toe.

Zo leest en wijzigt een workflow OneUptime-gegevens. Een webhook van je CI-tool kan bijvoorbeeld **Incident aanmaken (één record)** gebruiken om een incident te openen met de details van de fout.

Deze componenten handelen als Projectbeheerder van het project van de workflow: wat een Projectbeheerder niet mag, of wat je abonnement niet bevat, wordt geweigerd, en het logboek van de uitvoering zegt waarom. Zie [Wat workflowstappen mogen](/docs/workflows/configuration#wat-workflowstappen-mogen).

### Een incident melden vanuit een sjabloon

**Incident aanmaken (één record)** kan het incident melden vanuit een van je [incidentsjablonen](/docs/incidents/settings#incidentsjablonen): kies het onder **Incidentsjabloon**, de eerste instelling van de stap. Het sjabloon vult elk veld in dat **JSON-object** weglaat — de titel, de beschrijving, de ernst, de begintoestand, de monitoren en andere resources, het bereikbaarheidsbeleid, de labels, de statuspagina's en de aangepaste velden — en de eigenaren ervan worden de eigenaren van het incident. Alles wat je in **JSON-object** instelt, gaat voor op het sjabloon, toestand inbegrepen, dus met een gekozen sjabloon hoeft **JSON-object** alleen te bevatten wat moet afwijken, en mag het leeg blijven.

Het incident legt het sjabloon waarvan het is gemeld vast in `createdIncidentTemplateId`. Die kolom stelt OneUptime zelf in: een stap die hem in **JSON-object** meestuurt, wordt geweigerd, en het logboek van de uitvoering verwijst je naar **Incidentsjabloon**. Een sjabloon uit een ander project, of een dat is verwijderd, laat de stap zijn uitgang **Fout** nemen, en op een abonnement zonder incidentsjablonen wordt de stap geweigerd met het abonnement dat nodig is. Zie [Hoe een sjabloon wordt toegepast](/docs/incidents/settings#hoe-een-sjabloon-wordt-toegepast).

### De middelen koppelen waar het om gaat

**Incident aanmaken (één record)** en **Waarschuwing aanmaken (één record)** hebben een instelling **Getroffen resources**: de hosts, netwerkapparaten, clusters, databases of services waar het record over gaat, op naam, adres of ID, gescheiden door komma's — ingetypt of overgenomen uit een eerdere stap, zoals de host die een waarschuwing uit een andere tool noemt. Elke vermelding wordt gezocht in elke soort middel die het record kan bevatten, als hele waarde en zonder op hoofdletters te letten: op naam, een netwerkapparaat ook op het adres waarop het wordt gepold of op zijn DNS-naam, een host op de naam die zijn agent meldt of op een van zijn IP-adressen, en een cloudresource op de ID van de provider. Elk middel waarop een vermelding past, wordt gekoppeld, naast wat **JSON-object** en het sjabloon al koppelen, tot 50 uit de eerste 25 vermeldingen.

Een vermelding die nergens op past, houdt de stap niet tegen: het record wordt toch gemaakt, en het logboek van de uitvoering zegt wat elke vermelding koppelde en welke nergens op pasten. Gearchiveerde middelen worden niet gekoppeld. Monitoren worden niet opgezocht: noem ze in **JSON-object** (`monitors` bij een incident, `monitorId` bij een waarschuwing), omdat een monitor aan een incident koppelen zijn bewaking pauzeert.

### Wie het vanaf het begin bezit

**Incident aanmaken (één record)** en **Waarschuwing aanmaken (één record)** hebben de instellingen **Eigenaarsgebruikers** en **Eigenaarsteams**: de personen en teams die het record bezitten vanaf het moment dat het wordt gemaakt. Kies ze, of neem ze over uit een eerdere stap: de id of het e-mailadres van een gebruiker, de id van een team, meerdere gescheiden door komma's, of een lijst. De eigenaren van het record horen ongeveer een minuut na het aanmaken dat het is gemaakt, iedere eigenaar die het dan heeft: wie je hier kiest, hoort er altijd bij, terwijl eigenaren die een latere stap toevoegt het missen zodra die stap meer dan een minuut later draait, en in hun plaats de Projecteigenaren worden ingelicht.

De stap vraagt als Projectbeheerder van het project van de workflow of hij ze mag toevoegen, voordat het record wordt opgeslagen: eigenaren die hij niet mag toevoegen, laten het aanmaken weigeren. Wie geen lid is van het project, of een team dat niet van het project is, wordt weggelaten, en het logboek van de uitvoering zegt dat: het record wordt toch gemaakt. Eigenaren die zo zijn toegevoegd, horen niet dat ze zijn toegevoegd: de melding dat het record is gemaakt, is degene die ze krijgen.

## Werken met records

Elk veld van een datacomponent gebruikt de eigen **kolom**namen van het record — dezelfde namen als de API, niet de labels van het formulier in het dashboard. De ID-kolom is `_id`. De spelling `id` wordt overal waar je een kolomnaam kunt typen als alias geaccepteerd, maar `_id` is wat een record teruggeeft, dus dat lees je bij de uitvoer:

```json
{ "_id": "00000000-0000-0000-0000-000000000000" }
```

**Query** bepaalt op welke records het component werkt. Sleutels zijn kolommen, waarden zijn waarop moet worden gematcht:

```json
{ "monitorType": "Website", "isEnabled": true }
```

Een query is altijd beperkt tot het project waarin de workflow draait. Je kunt de records van een ander project niet bereiken, en je hoeft het project niet zelf aan de query toe te voegen.

**JSON-object** bij Create One, **JSON-array** bij Create Many en **Gegevens (JSON-object)** bij de Update-componenten bevatten de velden om te schrijven, met dezelfde sleutels:

```json
{ "name": "Checkout API", "monitorType": "Website" }
```

Bij de Create-componenten wordt een sleutel die geen kolom is weggelaten en noemt het logboek van de uitvoering hem, dus kijk daar als een veld niet aankomt. Een Update met zo'n sleutel wordt geweigerd, en het logboek van de uitvoering noemt de sleutel. **Velden om door te geven**, bij de Find-componenten en de triggers, kies je uit een lijst; **Bewerken als JSON** toont daar dezelfde kolomsleutels met de waarde `true`: `{"_id": true, "name": true}`. De velden van een gekoppeld record staan onder zijn sleutel, zoals in `{"monitor": {"name": true}}`: `{"monitor": true}` geeft alleen de ID ervan door.

**Aangepaste velden** zijn één kolom, `customFields`, met de waarde van elk aangepast veld onder de naam van het veld. De Update-componenten wijzigen alleen de aangepaste velden die je noemt, en alle andere houden hun waarde:

```json
{ "customFields": { "Notification Count": 1 } }
```

stelt **Notification Count** in en laat de andere aangepaste velden van het record zoals ze waren. Zet een aangepast veld op `null` om het te wissen, of zet `customFields` zelf op `null` om ze allemaal te wissen. Twee workflows die op hetzelfde moment verschillende aangepaste velden van hetzelfde record bijwerken, komen allebei aan. Dit geldt alleen voor de Update-componenten: de OneUptime-API schrijft `customFields` in zijn geheel, dus een verzoek aan de API moet elk aangepast veld bevatten dat je wilt houden.

Elk aangepast veld van het project staat als eigen veld vermeld overal waar een component de velden van een record noemt: bij de velden die een component schrijft, met de invoer van zijn type en de eigen opties van een keuzelijst; in de voorwaarden van een query; bij de waarden die een latere stap kan gebruiken; en bij de velden die een trigger in de gaten houdt, zodat een workflow kan draaien wanneer één aangepast veld verandert. Een aangepast bestandsveld wordt naar een record geüpload en is daarom het enige type dat in JSON blijft.

Je typt deze sleutels zelden zelf. In de instellingen van het component toont **Add a field** (of **Add a condition** bij een query) de kolommen van het model op naam, met het soort waarde dat elke kolom aanneemt. Zoek op naam, op kolomsleutel of op wat het veld doet, en druk op **Enter** om de beste overeenkomst toe te voegen. Bij het aanmaken komen eerst de velden zonder welke het record niet kan worden aangemaakt, dan de hoofdvelden van het model (die het voor je invult als je ze weglaat) en dan de rest.

Een veld dat naar een ander record verwijst, zoals de ernst van een incident, toont de records van het project op naam: kies er een, en de ID wordt voor je ingevuld. Een lijst met records, zoals de labels van een incident, werkt op dezelfde manier. Wil je in plaats daarvan een waarde uit een eerdere stap gebruiken, klik dan op `{ }` naast de lijst.

Velden die OneUptime zelf invult, worden niet aangeboden als je een record schrijft: de `_id` van het record, **Aangemaakt op**, **Bijgewerkt op**, **Aangemaakt door gebruiker**, slugs, recordnummers en meldingsstatussen. Wie een record aanmaakte, archiveerde of oploste, en wanneer, is nooit aan een workflow om in te stellen: een record dat een workflow aanmaakt, heeft geen maker, een waarde die een workflow voor een van die velden naast andere velden meestuurt, wordt genegeerd, en een Update die verder niets meestuurt, mislukt met een melding die ze noemt. Een update biedt alleen velden die na het aanmaken van een record kunnen veranderen. Een query biedt wel de ID, de tijdstempels en **Aangemaakt door gebruiker** aan, omdat die nuttig zijn om op te filteren. **Deleted At** wordt nergens aangeboden: records worden echt verwijderd, dus het is altijd leeg.

**Overslaan** en **Limiet** zijn twee getalvelden bij Find Many, Update Many en Delete Many, onder **Meer velden** — `Skip: 0` met `Limit: 100` neemt de eerste honderd overeenkomsten. **Limiet** is standaard `10`, en bij Update Many en Delete Many beperkt het hoeveel records er echt worden geschreven, niet alleen hoeveel er terugkomen. Dus `Items Deleted: 10` betekent dat er tien records zijn verwijderd, niet dat er tien overeenkwamen. Verhoog **Limiet** als je er meer dan tien wilt wijzigen.

Delete One en Delete Many op een query maken een geschiedenis nooit leeg. Bij de statusgebeurtenissen van een monitor, en bij de statusgeschiedenis van incidenten, waarschuwingen, onderhoudsgebeurtenissen en episodes, verwijderen ze nooit de huidige status van een record, en ze houden elke statusgebeurtenis van een monitor die een deel van de laatste 90 dagen beslaat, zodat een statuspagina een monitor nooit grijs toont. Het logboek van de uitvoering zegt hoeveel er zijn gehouden. Om één bepaalde gebeurtenis te verwijderen, vraag je die op via haar `_id`.

**Succes** en **Fout** zeggen of de query draaide, niet wat hij vond. Een query die nergens mee overeenkomt, geeft `0` terug en gaat toch via **Succes** — dat is geen fout. Om te vertakken op de vraag of er iets overeenkwam, lees je het teruggegeven aantal in een **Als / Anders**-blok.

## Volgende stappen

:::cards
- [Variabelen](/docs/workflows/variables): Geef waarden door tussen blokken en houd geheimen erbuiten.
- [Uitvoeringen](/docs/workflows/runs-and-logs): Zie wat elk blok bij een uitvoering ontving en teruggaf.
- [Configuratie en veiligheid](/docs/workflows/configuration): Limieten, machtigingen en wat stappen mogen.
:::
