# Notifikationsmetoder

En notifikationsmetode er en adresse, OneUptime må nå dig på i ét projekt: en e-mailadresse, et telefonnummer til sms eller opkald, et WhatsApp-nummer, en Telegram-konto, din Slack-, Microsoft Teams- eller Mattermost-konto, en telefon eller browser til push-notifikationer eller en webhook. Du tilføjer dem under **Brugerindstillinger → Notifikationsmetoder**, bekræfter dem, og OneUptime begynder straks at bruge dem til dine tilkald.

> [!TIP]
> Ny her? Følg guiden først: [Bliv tilkaldt via opkald, SMS eller push](/docs/guides/paging).

:::cards
- [Vælg en metode](#vælg-en-metode): Hvad hver metode kræver, og hvordan den bekræftes.
- [Tilføj og bekræft en metode](#tilføj-og-bekræft-en-metode): E-mail, sms, opkald og WhatsApp, med en kode på 6 cifre.
- [Webhooks](#webhooks): Send tilkald til dit eget endpoint, signeret hvis du vil.
- [Slå en kanal til for dit projekt](#slå-en-kanal-til-for-dit-projekt): Hvorfor sms, opkald, WhatsApp eller Telegram kan mangle.
:::

## Sådan bliver en metode aktiv

```mermaid title="Fra en ny adresse til en, der tilkalder dig"
flowchart TB
    add["Du tilføjer en metode"] --> code["OneUptime sender<br/>en kode til den"]
    code --> verify["Du indtaster koden"]
    verify --> verified["Metoden er bekræftet"]
    verified --> rules["En regel for hver<br/>alvorlighed, straks"]
    rules --> used["Tilkald og nyheder<br/>kan nå den"]
```

En metode, du ikke har bekræftet, bliver aldrig brugt. Push-enheder, Slack, Microsoft Teams, Mattermost og webhooks klarer sig uden kode: at registrere en enhed eller forbinde din konto beviser, at den er din, og en webhook kræver intet bevis. At bekræfte en metode tilføjer straks dine [standardregler](/docs/notifications/on-call-rules#de-regler-du-starter-med) for den, så et nyt telefonnummer tilkalder dig for hver alvorlighed, indtil du ændrer dets regler.

## Vælg en metode

Hver fane i **Notifikationsmetoder** indeholder et eller flere kort, ét pr. slags metode:

| Kort | Fane | Hvad du tilføjer | Hvordan den bekræftes |
| --- | --- | --- | --- |
| **E-mails til meddelelser** | **Direkte kontakt** | En e-mailadresse | En kode via e-mail |
| **Telefonnumre til SMS-meddelelser** | **Direkte kontakt** | Et telefonnummer | En kode via sms |
| **Telefonnumre til opkaldsnotifikationer** | **Direkte kontakt** | Et telefonnummer | En kode, der læses op i et opkald, eller ingen for et nummer, der er bekræftet til sms |
| **WhatsApp-numre til notifikationer** | **Direkte kontakt** | Et WhatsApp-nummer | En kode via WhatsApp |
| **Telegram-konti til notifikationer** | **Direkte kontakt** | Din Telegram-konto | En besked til OneUptime-botten |
| **Slack-konto til notifikationer** | **Arbejdsområdeapps** | Din Slack-konto | At forbinde din konto med projektets arbejdsområde |
| **Microsoft Teams-konto til notifikationer** | **Arbejdsområdeapps** | Din Microsoft Teams-konto | At forbinde din konto med projektets arbejdsområde |
| **Mattermost-konto til notifikationer** | **Arbejdsområdeapps** | Din Mattermost-konto | At forbinde din konto med projektets arbejdsområde |
| **Enheder til push-notifikationer** | **Push-notifikationer** | En telefon med appen OneUptime On-Call, eller en browser | At registrere enheden |
| **Webhooks til notifikationer** | **Webhooks** | Et HTTPS-endpoint af dine egne | Ingen |

**Arbejdsområdeapps** vises kun, når projektet har forbundet Slack, Microsoft Teams eller Mattermost, og indeholder kun dem, det har forbundet. Sms, opkald, WhatsApp og Telegram kan være slået fra for hele projektet; se [Slå en kanal til for dit projekt](#slå-en-kanal-til-for-dit-projekt).

## Tilføj og bekræft en metode

E-mailadresser, sms-numre, opkaldsnumre og WhatsApp-numre bekræftes med en kode på 6 cifre.

:::steps
### Åbn dine metoder

Gå til **Brugerindstillinger → Notifikationsmetoder**. **Direkte kontakt** er den første fane.

### Tilføj adressen

Klik på metodens tilføj-knap i dens kort, for eksempel **Tilføj Telefonnummer til SMS-meddelelser**. Indtast **E-mail**, eller **Telefonnummer** i internationalt format, for eksempel `+11234567890`, og gem.

### Indtast koden

Bekræftelsesdialogen åbner af sig selv og fortæller, hvor koden blev sendt hen, og hvor længe den gælder. Skriv koden i **Bekræftelseskode**, og klik på **Bekræft**.

### Tjek rækken

Rækken er nu markeret som **Bekræftet**. Lukkede du dialogen for tidligt? Klik på **Bekræft** i rækken for at åbne den igen.
:::

- En kode gælder i 15 minutter. Fem forkerte forsøg annullerer den, og du skal bruge en ny.
- **Send en ny kode**, eller **Ring til mig med en ny kode** for et opkaldsnummer, findes i dialogen. Du kan bede om en ny et minut efter den forrige.
- Et nummer, du har bekræftet til sms, er også bekræftet til opkald. At tilføje det under **Telefonnumre til opkaldsnotifikationer** kræver ingen kode, og at bekræfte et sms-nummer bekræfter også det opkaldsnummer, du har tilføjet til det.
- Din login-e-mail er der allerede, bekræftet, fra den dag, du blev medlem af projektet.

## Forbind Telegram

:::steps
### Tilføj kontoen

Klik i **Telegram-konti til notifikationer** på **Tilføj Telegram-konto**. **Telegram-brugernavn (valgfrit)** er kun en etiket til dig selv og kan stå tomt.

### Skriv til botten

Klik på **Bekræft** i den nye række. Dialogen **Bekræft Telegram-konto** giver dig tre måder at nå OneUptime-botten på: scan QR-koden med din telefon, klik på **Åbn i Telegram**, eller søg efter botten i Telegram, og send den `/start`-kommandoen, som dialogen viser.

### Bekræft det

Klik tilbage i OneUptime på **Jeg har sendt beskeden – tjek**. Så snart botten har din besked, er kontoen bekræftet.
:::

**Rotér kode** laver en ny kode til en konto, der endnu ikke er bekræftet. QR-koden og linket, du åbnede før, holder så op med at virke. I en selvhostet OneUptime forbinder serverens administrator en Telegram-bot, før nogen kan forbinde en konto.

## Slack, Microsoft Teams og Mattermost

1. Forbind din egen konto med projektets arbejdsområde: **Brugerindstillinger → Arbejdsområde → Slack**, **Microsoft Teams** eller **Mattermost**. Se [Slack](/docs/workspace-connections/slack), [Microsoft Teams](/docs/workspace-connections/microsoft-teams) og [Mattermost](/docs/workspace-connections/mattermost).
2. Klik på fanen **Arbejdsområdeapps** på **Tilføj Slack-konto**, **Tilføj Microsoft Teams-konto** eller **Tilføj Mattermost-konto**. Kontoen er bekræftet, så snart den er tilføjet.
3. Klik på **Send testbesked** i dens række. Tilkald kommer som direkte beskeder fra OneUptime-appen, eller i Mattermost fra projektets bot.

## Push-notifikationer

Fanen **Push-notifikationer** viser dine **Enheder til push-notifikationer**.

- **En telefon.** Installér appen OneUptime On-Call, forbind den til dit OneUptime, log ind, og tillad notifikationer: telefonen tilføjer sig selv til listen. Se [Apps – Oversigt](/docs/mobile-desktop-apps/index).
- **Denne browser.** Klik på **Registrer enhed**, udfyld **Enhedsnavn**, og tillad notifikationer, når browseren spørger.
- **Testnotifikation** i en enheds række sender en push til den med det samme.
- **Kritiske advarsler** viser, om telefonens tilkald bryder igennem lydløs tilstand og Forstyr ikke. Det slås til i appen, aldrig her, og en browser kan ikke. Se [Kritiske vagtadvarsler](/docs/self-hosted/push-notifications#kritiske-vagtalarmer-tilsidesætter-lydløs-tilstand).
- En enhed markeret med **Modtager ikke notifikationer** får intet sendt. Åbn appen på den telefon, eller registrer browseren igen, så er den med igen.

## Webhooks

En webhook sender hvert tilkald som JSON til et HTTPS-endpoint af dine egne, så et værktøj af dine egne kan handle på det.

:::steps
### Tilføj webhooken

Klik på fanen **Webhooks** på **Tilføj Webhook**. Udfyld **Navn** med noget, du kan genkende, derefter **Webhook-URL** og **Signeringshemmelighed (valgfri)**.

### Send en test

Klik på **Send test** i dens række. Dit endpoint modtager en begivenhed, hvis `eventType` er `test`.

### Tjek, hvad der kommer

Et tilkald er en JSON-`POST` som den nedenfor. Svar med en vilkårlig `2xx`-status inden for 10 sekunder; omdirigeringer følges ikke.
:::

```json title="Et tilkald, som dit endpoint modtager det"
{
  "eventType": "on-call.incident.created",
  "timestamp": "2026-10-15T09:30:00.000Z",
  "projectId": "6a3f0d2e-1c4b-4e8a-9b7d-2f5c8e1a0b3c",
  "userId": "0c9e8d7f-6b5a-4c3d-8e2f-1a0b9c8d7e6f",
  "incident": {
    "id": "5b4a3c2d-1e0f-4a9b-8c7d-6e5f4a3b2c1d",
    "title": "Checkout API is down",
    "description": "Health check failed from 3 probes.",
    "incidentNumber": 42,
    "incidentNumberWithPrefix": "INC-42",
    "severity": "Critical Incident",
    "state": "Identified"
  },
  "onCallPolicyId": "7d6c5b4a-3e2f-4d1c-9b8a-7f6e5d4c3b2a",
  "onCallPolicyEscalationRuleId": "8e7d6c5b-4a3f-4e2d-8c1b-9a8f7e6d5c4b"
}
```

| `eventType` | Sendes for | Postens nøgle |
| --- | --- | --- |
| `on-call.incident.created` | En hændelse | `incident` |
| `on-call.alert.created` | En advarsel | `alert` |
| `on-call.incidentEpisode.created` | En hændelsesepisode | `incidentEpisode` |
| `on-call.alertEpisode.created` | En advarselsepisode | `alertEpisode` |

De nyheder, du slår til for Webhook i **Notifikationsindstillinger**, kommer til det samme endpoint, med indstillingens begivenhed i `eventType` og et kort resumé i `subject` og `message`.

Hver anmodning har `X-OneUptime-Event`, begivenhedstypen. Med en signeringshemmelighed har den også `X-OneUptime-Signature`: `sha256=` efterfulgt af HMAC-SHA256 af den rå body, i hex. Tjek den, før du stoler på anmodningen:

```javascript title="verify-signature.js"
const crypto = require("crypto");

// rawBody: the request body exactly as it arrived, before any JSON parsing.
function isFromOneUptime(rawBody, signatureHeader, secret) {
  const expected =
    "sha256=" + crypto.createHmac("sha256", secret).update(rawBody).digest("hex");
  const received = Buffer.from(signatureHeader || "");
  const wanted = Buffer.from(expected);
  return received.length === wanted.length && crypto.timingSafeEqual(received, wanted);
}
```

En webhook kræver ingen bekræftelse, så når du tilføjer den, tilføjes dens regler med det samme. Private og interne adresser afvises, medmindre administratoren af en selvhostet server tillader dem: se [Adgang til privat netværk](/docs/self-hosted/private-network-access#webhooks-og-arbejdsgange).

Din webhooks adresse gemmes krypteret, og kun du læser den igen: en Slack-, Microsoft Teams- eller Discord-adresse indeholder en hemmelighed, og alle, der har den, kan sende til dit endpoint. Dine notifikationsregler nævner webhooken ved dens **Navn**, og projektets webhooklogge beholder kun adressens skema og vært.

## Slå en kanal til for dit projekt

**SMS**, **Telefonopkald**, **WhatsApp** og **Telegram** er slået fra i hvert nyt projekt, fordi hver besked koster penge: I OneUptime Cloud betales den af projektets saldo, og sms og opkald går i stedet gennem projektets egen Twilio-konto, når projektets standardkonto sender dem. E-mail, push, Slack, Microsoft Teams, Mattermost og webhooks er altid slået til.

Så længe en kanal er slået fra, kan ingen i projektet tilføje en metode på den: dens kort har ingen tilføj-knap og fortæller, hvem der kan slå den til. En Projektejer, en **Faktureringsadministrator** eller en person med **Manage Billing** slår den til, i kortet **Notifikationskanaler** under **Projektindstillinger → Notifikationer → Notifikationskanaler**. En Projektadministrator kan ikke. I en selvhostet OneUptime kræver sms og opkald desuden en Twilio-konto eller en gateway, du selv driver, og Telegram en bot, som serverens administrator forbinder; se [Twilio-integration](/docs/self-hosted/twilio-integration), [SMS- og opkaldsgateway](/docs/self-hosted/sms-and-call-gateway), [Telegram-integration](/docs/self-hosted/telegram-integration) og [WhatsApp-integration](/docs/self-hosted/whatsapp-integration).

## Slet en metode

Klik på **Slet** i metodens række. At slette en metode sletter hver vagtregel, der bruger den, så dialogen tæller først disse regler og nævner hver alvorlighed, som sletningen ville efterlade helt uden regel. Den siger også, når intet tilkald længere ville nå dig: fordi der ikke er nogen bekræftet metode tilbage, eller fordi det, der er tilbage, er på kanaler, der er slået fra, eller dets seneste tilkald ikke blev leveret.

## Fejlfinding

:::details Et kort har ingen tilføj-knap
Den kanal er slået fra i dette projekt. Kortet fortæller, hvem der kan slå den til; se [Slå en kanal til for dit projekt](#slå-en-kanal-til-for-dit-projekt).
:::

:::details Koden kom aldrig
E-mails kan tage et par minutter og havner nogle gange i spam; sms'er kan tage et minut. Vent et minut, og klik så på **Send en ny kode** i dialogen. **Projektindstillinger → Notifikationer → Notifikationslogs** viser, hvad der skete med beskeden. Den, der må læse de logs, får **Åbn Notifikationslogs** under koden, som åbner beskedens fane; alle andre bliver bedt om at spørge en Projektejer eller Projektadministrator.
:::

:::details Det mislykkes at tilføje min Slack-konto
Forbind først din konto under **Brugerindstillinger → Arbejdsområde → Slack**, og klik så igen på **Tilføj Slack-konto**. Fejldialogen har en knap, der fører dig derhen.
:::

:::details Min telefon får ingen push-notifikationer
Tjek, at telefonen står under **Enheder til push-notifikationer**, og send den en **Testnotifikation**. Se [Ofte stillede spørgsmål og fejlfinding](/docs/mobile-desktop-apps/faq-troubleshooting#notifikationer).
:::

### Siden siger, at serveren ikke kan sende sms

Din server har lige nu ingen virkende måde at sende sms eller foretage opkald på: intet er sat op, eller det, der er sat op, fejler. Indtil det virker, står det på siden, og du kan ikke tilføje et nummer til det. Spørg din servers administrator, som i stedet ser et link til indstillingerne. Et projekt med sin egen Twilio-konfiguration sender gennem den og berøres ikke. E-mail fungerer på samme måde.

## Næste skridt

:::cards
- [Sådan når man mig](/docs/notifications/on-call-rules): Bestem, hvilken metode hvert tilkald prøver, og hvornår.
- [Notifikationsindstillinger](/docs/notifications/notification-settings): Vælg de nyheder, du hører om, og via hvilke kanaler.
- [Apps – Oversigt](/docs/mobile-desktop-apps/index): Få tilkald på din telefon eller computer.
- [Sådan når OneUptime dig](/docs/notifications/index): Hvordan metoder, regler og indstillinger hænger sammen.
:::
