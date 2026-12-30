# Meldingslogboeken

Meldingslogboeken tonen elk bericht dat OneUptime voor je project heeft verzonden, met een tabblad per kanaal, en wat er van elk bericht is geworden: of het is vertrokken, of het is aangekomen en, zo niet, waarom. Open ze via **Projectinstellingen → Meldingen → Meldingslogboeken**, of via **Meldingslogboeken** bij een incident, een waarschuwing, een onderhoudsgebeurtenis, een statuspagina of een bereikbaarheidsbeleid, voor wat erover is verzonden. In het bericht van een oproep staat `[link]` in plaats van de links die hem bevestigen en escaleren: die zijn alleen voor de persoon aan wie hij is verzonden.

:::cards
- [Een status lezen](#een-status-lezen): De kleur zegt waar het bericht is, en wie ernaar wijst, ziet wat het betekent.
- [Sms](#sms): Bezig met verzenden, dan Verzonden, dan Afgeleverd, zoals de provider het meldt.
- [Gesprekken](#gesprekken): Bezig met bellen, en dan hoe het gesprek eindigde.
- [WhatsApp en Telegram](#whatsapp-en-telegram): Wat elke app meldt nadat die een bericht heeft aangenomen.
- [E-mail, push, webhooks en werkruimten](#e-mail-push-webhooks-en-werkruimten): Succes, of Fout en waarom, en of een e-mail onbestelbaar was.
- [Als een sms op Verzonden blijft staan](#als-een-sms-op-verzonden-blijft-staan): Providers die nooit terugmelden, en meldingen die nooit aankomen.
:::

## Een status lezen

Elke status is een label waarvan de kleur zegt waar het bericht is:

| Kleur | Waar het bericht is |
| --- | --- |
| Grijs | Overgedragen, of vastgehouden voor een samenvatting, en er is nog niets teruggekomen, zoals **Bezig met verzenden**. |
| Blauw | De provider heeft het, en moet nog zeggen hoe het afliep, zoals **Verzonden** bij een sms of **Bezig met bellen** bij een gesprek. |
| Groen | Het heeft de persoon bereikt, zoals **Afgeleverd**, of dit is de laatste status die het krijgt. |
| Geel | Het heeft de telefoon bereikt en niemand nam op, zoals **Gemiste oproep**, het ging met een waarschuwing, of het is vastgehouden en was daarna niet meer nodig. |
| Rood | Het heeft de persoon niet bereikt, zoals **Niet afgeleverd**, **Mislukt**, **Fout** of **Saldo te laag**. |

Wijs een status aan, tik erop of ga er met de Tab-toets naartoe, en hij zegt wat hij betekent en wat er daarna komt. **Statusbericht bekijken**, in het menu van de rij, toont wat de provider antwoordde, zoals de ID van het bericht of waarom het mislukte. Het filter **Status** van elk tabblad toont elke status die het tabblad kan laten zien, in de volgorde waarin een bericht ze doorloopt. De tabbladen voor sms, telefoonoproepen, WhatsApp, Telegram en webhooks kunnen ook een kolom **Pogingen** tonen: hoeveel pogingen er nodig waren om het bericht over te dragen. Een poging die de provider nooit bereikte, omdat de naam ervan niet kon worden opgezocht of de provider de verbinding weigerde, wordt een seconde of twee later opnieuw gedaan. Een poging die de provider misschien wel heeft bereikt, wordt nooit herhaald, zodat geen enkel bericht twee keer wordt verstuurd.

De kaart **Wie bericht kreeg**, in het overzicht van een incident of een waarschuwing, het resultaat van een testoproep en je **Bereikbaarheidslogboeken** tonen de status van elk bericht op dezelfde manier, in dezelfde kleuren: een gesprek dat nog overgaat, staat daar ook op **Bezig met bellen**, nooit op **Verzonden**, een sms die de provider heeft afgeleverd, staat op **Afgeleverd**, en een WhatsApp-bericht dat is geopend, staat op **Gelezen**. Onder een bericht dat mislukte of niet werd beantwoord, zeggen de kaart "Wie bericht kreeg" en het resultaat van een testoproep in jouw taal waarom: wat de foutcode betekent en wat je kunt doen, met de code gelinkt aan de pagina van Twilio, of hoe het gesprek eindigde.

## Sms

```mermaid title="De statussen van een sms, van OneUptime tot de telefoon"
flowchart TB
    sending["Bezig met verzenden:<br/>onderweg<br/>naar de provider"] --> sent["Verzonden:<br/>de provider heeft hem"]
    sent --> delivered["Afgeleverd:<br/>hij bereikte<br/>de telefoon"]
    sent --> undelivered["Niet afgeleverd:<br/>de provider kon<br/>hem niet afleveren"]
    sending --> failed["Mislukt:<br/>hij kon niet<br/>worden verzonden"]
```

| Status | Wat het betekent |
| --- | --- |
| **Bezig met verzenden** | OneUptime heeft de sms aan Twilio overgedragen, dat hem doorgeeft aan de provider. |
| **Verzonden** | De provider heeft de sms geaccepteerd. Hij gaat naar **Afgeleverd** of **Niet afgeleverd** zodra de provider terugmeldt. |
| **Afgeleverd** | De provider heeft bevestigd dat de sms de telefoon heeft bereikt. Dit is de laatste status van een sms die is aangekomen. |
| **Niet afgeleverd** | De provider kon hem niet afleveren. **Foutcode** vertelt waarom, en wat de code betekent. |
| **Mislukt** | Twilio kon hem niet verzenden. **Foutcode** vertelt waarom. |
| **Fout** | Hij is niet verzonden, bijvoorbeeld omdat sms uit staat voor het project, of omdat Twilio het nummer weigerde. **Statusbericht bekijken** vertelt waarom. |
| **Saldo te laag** | Hij is niet verzonden: het saldo van het project was te laag om ervoor te betalen. |
| **Succes** | Hij is verzonden voordat OneUptime de aflevering volgde, en Twilio heeft hem geaccepteerd. |
| **Vastgehouden** | De persoon had de [limiet](/docs/on-call/policies#smsen-en-oproepen-beperken-bij-een-storm-aan-waarschuwingen) van het project bereikt, dus is het niet apart verstuurd. In plaats van alles wat is vastgehouden gaat er één samenvatting uit: **Statusbericht bekijken** vertelt wanneer. |
| **Verzonden in samenvatting** | Het is vastgehouden, en één samenvatting heeft de persoon alles gemeld wat was vastgehouden. **Statusbericht bekijken** vertelt wanneer. |
| **Overgeslagen** | Het is vastgehouden, en geen samenvatting hoefde het te melden: niemand had het nog nodig, of de oproep zelf ging in plaats daarvan uit. |

Een sms die de eigen sms- en belgateway van de server heeft aangenomen, blijft op **Verzonden** staan, in het groen: de gateway meldt geen aflevering, dus dat is zijn laatste status.

Twilio meldt elke wijziging aan OneUptime zodra die gebeurt, ondertekend met het auth-token van het account waarmee de sms is verzonden, en OneUptime weigert elke melding die niet van Twilio komt. Daarvoor moet Twilio je server kunnen bereiken: zie [Twilio-integratie](/docs/self-hosted/twilio-integration).

### Foutcodes

Elke code onder **Foutcode** opent de pagina van Twilio over die code, met wat hem kan veroorzaken. Onder de codes waarmee een sms het vaakst mislukt, zegt het logboek in één regel wat ze betekenen, en zeggen de kaart "Wie bericht kreeg" en het resultaat van een testoproep ook wat je kunt doen:

| Code | Wat het betekent | Wat je kunt doen |
| --- | --- | --- |
| `20003` | Twilio heeft de inloggegevens van het account niet geaccepteerd. | Controleer de account-SID en het authenticatietoken van het Twilio-account waarmee is verzonden. |
| `21211` | Het nummer is geen geldig telefoonnummer. | Controleer het nummer, met landcode, in de meldingsmethoden van de ontvanger. |
| `21408` | Het Twilio-account mag geen sms-berichten naar dit land verzenden. | Sta sms naar dit land toe in de geografische machtigingen van het Twilio-account. |
| `21606` | Het afzendernummer kan geen sms verzenden voor dit Twilio-account. | Verzend vanaf een nummer van het Twilio-account dat sms kan verzenden. |
| `21608` | Een Twilio-proefaccount kan alleen verzenden naar nummers die erin zijn geverifieerd. | Verifieer het nummer in het Twilio-account, of upgrade het account. |
| `21610` | De ontvanger heeft STOP geantwoord, dus Twilio stuurt deze persoon vanaf dit nummer geen sms meer. | De ontvanger kan START naar het afzendernummer sturen om er weer sms van te ontvangen. |
| `21612` | Het afzendernummer kan dit nummer niet bereiken. | Verzend vanaf een nummer dat dit nummer kan bereiken, zoals een nummer uit hetzelfde land. |
| `21614` | Het nummer is geen mobiel nummer, maar bijvoorbeeld een vaste lijn. | Gebruik een mobiel nummer voor sms, of bel de ontvanger. |
| `30001` | Er zijn te veel sms-berichten tegelijk verzonden, en de wachtrij van Twilio is overgelopen. | Probeer het zo opnieuw, of verzend minder sms-berichten tegelijk. |
| `30002` | Het Twilio-account is opgeschort voordat de sms werd verzonden. | Vraag Twilio het account te herstellen. |
| `30003` | De telefoon staat uit of is onbereikbaar. | Bereik de ontvanger op een andere manier, of probeer het opnieuw zodra de telefoon weer aan staat. |
| `30004` | Het nummer is geblokkeerd voor het ontvangen van de sms. | Vraag de ontvanger het afzendernummer te deblokkeren, of bereik deze op een andere manier. |
| `30005` | Het nummer is onbekend en bestaat misschien niet meer. | Controleer het nummer in de meldingsmethoden van de ontvanger. |
| `30006` | Het nummer kan geen sms ontvangen, bijvoorbeeld omdat het een vaste lijn is. | Gebruik een mobiel nummer voor sms, of bel de ontvanger. |
| `30007` | Twilio of de provider heeft de sms als spam gefilterd. | Registreer het afzendernummer bij Twilio voor het land waarnaar het verzendt, zodat providers het vertrouwen. |
| `30008` | De provider kon de sms niet afleveren en zei niet waarom. | Probeer het opnieuw. Blijft het mislukken, neem dan contact op met Twilio-support. |
| `30032` | Het gratis afzendernummer is nog niet geverifieerd. | Verifieer het gratis nummer in de Twilio-console. |
| `30034` | Het afzendernummer is niet geregistreerd voor A2P 10DLC, wat providers in de VS vereisen. | Registreer het afzendernummer voor A2P 10DLC in de Twilio-console. |

Een code die niet van Twilio is, zoals de HTTP-status waarmee je sms- en belgateway antwoordde, wordt getoond zoals hij is.

## Gesprekken

| Status | Wat het betekent |
| --- | --- |
| **Bezig met bellen** | De provider heeft het gesprek gestart. Dit verandert zodra de provider meldt hoe het gesprek is geëindigd. |
| **Succes** | Het gesprek is beantwoord, en **Statusbericht bekijken** vertelt hoe lang het duurde. Een gesprek dat de eigen sms- en belgateway van de server heeft aangenomen, staat op **Succes** zodra de gateway het accepteert, tenzij de gateway meldt hoe gesprekken eindigen. |
| **Gemiste oproep** | De telefoon ging over zonder antwoord: niemand nam op. |
| **Bezet** | De lijn was bezet, of de oproep werd geweigerd. |
| **Voicemail** | De voicemail heeft een bereikbaarheidsoproep aangenomen. **Statusbericht bekijken** vertelt of er een bericht is achtergelaten. |
| **Fout** | Het gesprek kon niet worden gestart of verbonden. |
| **Saldo te laag** | Het is niet gestart: het saldo van het project was te laag om ervoor te betalen. |
| **Vastgehouden** | De persoon had de [limiet](/docs/on-call/policies#smsen-en-oproepen-beperken-bij-een-storm-aan-waarschuwingen) van het project bereikt, dus is er niet apart gebeld. In plaats van alles wat is vastgehouden gaat er één samenvatting uit: **Statusbericht bekijken** vertelt wanneer. |
| **Verzonden in samenvatting** | Het is vastgehouden, en één samenvatting heeft de persoon alles gemeld wat was vastgehouden. **Statusbericht bekijken** vertelt wanneer. |
| **Overgeslagen** | Het is vastgehouden, en geen samenvatting hoefde het te melden: niemand had het nog nodig, of de oproep zelf ging in plaats daarvan uit. |

## WhatsApp en Telegram

Een WhatsApp-bericht staat **In de wachtrij** terwijl OneUptime het overdraagt, op **Verzonden** zodra WhatsApp het accepteert, op **Afgeleverd** zodra het de telefoon bereikt, en op **Gelezen** zodra het wordt geopend, als de persoon leesbevestigingen deelt. **Mislukt** is een bericht dat WhatsApp niet kon afleveren, en **Waarschuwing** een bericht dat het met een waarschuwing verzond: **Statusbericht bekijken** vertelt wat WhatsApp meldde. **Fout** en **Saldo te laag** betekenen dat het niet is verzonden, net als bij een sms.

Telegram meldt niets meer nadat het een bericht heeft aangenomen, dus **Verzonden** is bij een Telegram-bericht groen: Telegram heeft het in de chat geplaatst, en dat is zijn laatste status.

## E-mail, push, webhooks en werkruimten

Deze tabbladen tonen **Succes** of **Fout**, en een e-mail kan meer zeggen, zoals hieronder. **Succes** betekent dat de mailserver de e-mail heeft geaccepteerd, de pushdienst de melding, het adres van de webhook heeft geantwoord dat het het verzoek heeft aangenomen, of de werkruimte heeft gedaan wat er werd gevraagd, en een pushmelding gaat naar **Fout** als de pushdienst later meldt dat hij niet is afgeleverd.

Waar de server de bounces en spamklachten van zijn maildienst leest (zie [Bounces en spamklachten lezen](/docs/emails/email-providers#bounces-en-spamklachten-lezen)), gaat een e-mail die via de eigen instellingen van de server is verstuurd verder dan **Succes**: naar **Afgeleverd** zodra de mailserver van de ontvanger hem aanneemt, naar **Onbestelbaar** als die server hem definitief heeft geweigerd, of naar **Als spam gemarkeerd** als de ontvanger hem zo heeft gemarkeerd. Een e-mail die de maildienst niet heeft verstuurd, of niet langer probeert af te leveren, gaat naar **Fout**. Elders, en voor een e-mail die via de eigen mailserver van je project is verstuurd, is **Succes** de laatste status.

**Statusbericht bekijken** vertelt waarom een bericht op **Fout** of **Onbestelbaar** staat, zoals **Reden** dat doet op het tabblad **Werkruimte**.

## Als een sms op Verzonden blijft staan

**Verzonden** betekent dat de provider de sms heeft en nog niet heeft teruggemeld. De meeste providers melden binnen seconden of minuten terug, maar sommige nooit: dan houdt ook Twilio de sms op `sent`, zoals zijn berichtenlogboeken tonen, en kan OneUptime niet weten of hij is aangekomen.

Een sms die op **Bezig met verzenden** blijft staan, is iets anders: de meldingen van Twilio bereiken OneUptime niet. Controleer of Twilio je server kan bereiken, en zoek in het logboek van de server naar regels die beginnen met `Twilio callback refused`: zie [Twilio-integratie](/docs/self-hosted/twilio-integration).

## Volgende stappen

:::cards
- [Twilio-integratie](/docs/self-hosted/twilio-integration): Verbind Twilio, en laat zijn afleveringsmeldingen OneUptime bereiken.
- [Sms- en belgateway](/docs/self-hosted/sms-and-call-gateway): Verzend sms en gesprekken via een eigen gateway.
- [Metrics voor de bezorging van meldingen](/docs/self-hosted/notification-delivery-metrics): Tel wat er in de hele installatie is afgeleverd.
:::
