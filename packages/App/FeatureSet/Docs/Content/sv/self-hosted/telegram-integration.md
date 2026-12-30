# Telegram-integration

Anslut en [Telegram](https://telegram.org)-bot till din självhostade OneUptime-server så att jourpersonal får larm, incidenter och statusuppdateringar direkt i Telegram. Konfigurationen tar ungefär en minut med [@BotFather](https://t.me/BotFather) och fungerar direkt bakom VPN eller brandvägg, utan inkommande port och utan `curl`-kommando.

:::cards
- [Anslut din bot](#anslut-din-bot): Skapa en bot med `@BotFather` och anslut den i ett steg.
- [Skicka ett testmeddelande](#skicka-ett-testmeddelande): Bekräfta att din bot kan leverera till en Telegram-chatt.
- [Aktivera Telegram för projekt](#aktivera-telegram-för-projekt): Slå på Telegram per projekt och koppla konton.
- [Polling jämfört med webhook](#polling-jämfört-med-webhook): Hur OneUptime tar emot `/start`-verifieringsmeddelanden.
- [Felsökning](#felsökning): Vanliga Telegram-fel och hur du löser dem.
:::

## Så fungerar det

```mermaid title="Koppling och larm via din Telegram-bot"
flowchart TB
    responder["Jourpersonal skickar<br/>/start-kod"] --> telegram["Telegram Bot API"]
    telegram -->|"Polling eller webhook"| oneuptime["OneUptime"]
    oneuptime -->|"Utgående HTTPS"| alert["Larm i jourpersonalens<br/>chatt"]
```

Utskick av larm använder alltid utgående HTTPS från OneUptime till `api.telegram.org`. För att koppla ett personligt Telegram-konto skickar varje jourperson `/start <code>` till din bot så att OneUptime kan spara deras chatt-ID. Som standard pollar OneUptime Telegram efter dessa meddelanden via utgående HTTPS (**Poll Telegram for Messages**), så inget behöver nå din server från internet.

## Anslut din bot

:::steps
### Skapa en bot i Telegram

Öppna Telegram, chatta med [@BotFather](https://t.me/BotFather) och skicka `/newbot`. Följ stegen för att välja ett visningsnamn och ett användarnamn som slutar på `bot` (till exempel `OneUptimeAlertsBot`). Kopiera bot-tokenet som BotFather ger dig, till exempel `8012345678:ABCdefGHIjklMNOpqrsTUVwxyz-0987654321`.

### Klistra in tokenet i OneUptime

Gå till **Inställningar → Telegram** i Admin Dashboard, klistra in tokenet i **Bot Token** och klicka på **Connect Bot**.

OneUptime verifierar tokenet mot Telegram, fyller i bottens användarnamn automatiskt och slår på **Poll Telegram for Messages**.
:::

Om din server inte når `api.telegram.org` när du sparar inställningarna klickar du på **Enter bot username manually** under tokenfältet för att spara **Bot Token** och **Bot Username** direkt.

## Skicka ett testmeddelande

:::steps
### Starta en chatt med din bot

Öppna din bot i Telegram (klicka på `@username`-länken högst upp på kortet **Telegram Bot**) och skicka `/start`. Telegram tillåter bara en bot att skriva till någon efter att personen startat en chatt med den.

### Hitta ditt chatt-ID

Skicka ett valfritt meddelande till [@userinfobot](https://t.me/userinfobot) i Telegram för att se ditt numeriska chatt-ID.

### Skicka testet

Ange det chatt-ID:t under **Send Test Message** och klicka på **Send Test Message**. Bekräfta att testmeddelandet kommer fram i Telegram.
:::

## Aktivera Telegram för projekt

:::steps
### Slå på Telegram i varje projekt

Telegram är avstängt som standard i varje nytt projekt. En Projektägare, en **Faktureringsadministratör** eller någon med **Manage Billing** slår på **Telegram** under **Projektinställningar → Aviseringar → Aviseringskanaler**. En Projektadministratör kan inte ändra den här växeln.

### Jourpersonal kopplar sina konton

Teammedlemmar öppnar **Användarinställningar → Aviseringsmetoder → Telegram** och klickar på **Add Telegram Account**. Dialogen **Verify Telegram Account** öppnas direkt så att de kan skanna QR-koden, klicka på **Open in Telegram** eller kopiera `/start`-kommandot till Telegram och sedan klicka på **I've sent the message — check**.

### Välj händelser och jourregler

När kontot verifieras läggs standardregler för jour till direkt. Jourpersonal väljer vilka uppdateringar som ska skickas i Telegram under **Användarinställningar → Aviseringsinställningar** och justerar sin eskaleringsordning under **Användarinställningar → Så når man mig**.
:::

## Polling jämfört med webhook

Användare kopplar sitt Telegram-konto genom att skicka `/start <code>` till din bot. OneUptime kan ta emot dessa meddelanden på två sätt:

| Läge | Bäst för | Inkommande åtkomst som krävs |
| --- | --- | --- |
| **Poll Telegram for Messages** (standard) | Nästan alla installationer, även bakom VPN eller brandvägg | Ingen (endast utgående HTTPS) |
| **Webhook** (valfritt) | Publika HTTPS-installationer som föredrar push från Telegram | `POST /api/notification/telegram/webhook` över HTTPS |

### Polling (rekommenderas)

**Connect Bot** aktiverar **Poll Telegram for Messages** automatiskt. OneUptime hämtar nya `/start`-meddelanden från Telegram med några sekunders mellanrum via utgående HTTPS, utan webhook-hemlighet och utan inkommande brandväggsregel. Om botten tidigare hade en registrerad webhook tar OneUptime bort den automatiskt eftersom Telegram levererar uppdateringar till antingen webhook eller `getUpdates`, aldrig båda.

### Webhook (valfritt)

Om din server går att nå via publik HTTPS och du föredrar att Telegram skickar `/start`-meddelanden direkt till OneUptime:

:::steps
### Öppna More settings

På **Admin Dashboard → Inställningar → Telegram** fäller du ut **More settings** längst ned på sidan.

### Stäng av polling

Stäng av **Poll Telegram for Messages**.

### Registrera webhooken med ett klick

Klicka på **Register Webhook**. OneUptime skapar ett starkt hemligt token på 43 tecken, sparar det och anropar automatiskt Telegrams `setWebhook`-API för `POST /api/notification/telegram/webhook`.
:::

I samma avsnitt kan du klicka på **Check Status** för att se Telegrams registrerade URL, väntande uppdateringar och senaste leveransfel, klicka på **Rotate Secret** för att skapa en ny `X-Telegram-Bot-Api-Secret-Token`-hemlighet och uppdatera Telegram, eller fälla ut **Show manual curl command** om du registrerar webhooken mot en egen reverse proxy-URL.

Telegram skickar webhook-anrop från `149.154.160.0/20` och `91.108.4.0/22`, så brandväggar kan begränsa inkommande trafik till dessa intervall. Se [Bakom en VPN eller brandvägg](/docs/self-hosted/behind-a-firewall#telegram).

## Felsökning

:::details "Forbidden: bot can't initiate conversation with a user"
Telegram hindrar bottar från att skriva till en användare innan användaren har startat en chatt med botten. Öppna botten i Telegram, skicka `/start` och prova **Send Test Message** igen.
:::

:::details "Telegram did not accept this bot token" eller "Unauthorized"
Kontrollera att du kopierade hela tokenet från `@BotFather` (`digits:characters`) utan extra mellanslag eller text runt omkring. Om tokenet återkallades i `@BotFather` klickar du på **Edit Bot** och sparar det aktuella tokenet.
:::

:::details Teammedlemmar kan inte lägga till ett Telegram-konto i ett projekt
Telegram är avstängt som standard i varje projekt. Be en Projektägare, en **Faktureringsadministratör** eller någon med **Manage Billing** att slå på **Telegram** under **Projektinställningar → Aviseringar → Aviseringskanaler**.
:::

:::details Kontoverifieringen stannar på "Still waiting"
Fäll ut **More settings** under **Admin Dashboard → Inställningar → Telegram**. Om **Poll Telegram for Messages** är på kontrollerar du att servern når `api.telegram.org` över HTTPS. Om du använder webhook klickar du på **Check Status** för att verifiera att Telegram når din HTTPS-slutpunkt utan certifikat- eller brandväggsfel.
:::

:::details "Telegram webhooks require an HTTPS URL"
Telegram levererar bara webhooks till publika HTTPS-slutpunkter med ett betrott TLS-certifikat. Låt **Poll Telegram for Messages** vara på om din OneUptime-server kör vanlig HTTP eller ligger på ett privat nätverk.
:::

## Nästa steg

:::cards
- [Aviseringsmetoder](/docs/notifications/notification-methods): Så kopplar och verifierar jourpersonal sina Telegram-konton.
- [Bakom en VPN eller brandvägg](/docs/self-hosted/behind-a-firewall#telegram): Håll OneUptime borta från det publika internet medan du använder Telegram-larm.
- [Telegram-arbetsflödessteg](/docs/integrations/telegram): Skicka larm- och incidentuppdateringar till en Telegram-grupp eller -kanal från ett arbetsflöde.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Mät leveransgrad och fel för Telegram.
:::
