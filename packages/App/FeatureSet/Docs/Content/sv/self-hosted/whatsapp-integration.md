# WhatsApp-integration

Anslut ditt [Meta WhatsApp Business Platform](https://business.facebook.com/)-konto till din självhostade OneUptime-server så att jourpersonal tar emot larm, incidenter och verifieringskoder via WhatsApp. Utskick kräver bara två uppgifter — en permanent **Access Token** och ditt numeriska **Phone Number ID** — och fungerar över utgående HTTPS utan inkommande port.

:::cards
- [Anslut Meta WhatsApp](#anslut-meta-whatsapp): Skapa en System User-token och verifiera uppgifterna i ett steg.
- [Godkänn meddelandemallar](#godkänn-meddelandemallar): Börja med de två viktigaste mallarna och kontrollera godkännandestatus live.
- [Skicka ett testmeddelande](#skicka-ett-testmeddelande): Bekräfta leverans med `oneuptime_test_notification`.
- [Aktivera WhatsApp för projekt](#aktivera-whatsapp-för-projekt): Slå på WhatsApp per projekt så att teammedlemmar kan verifiera sina nummer.
- [Leveransstatus-webhooks (valfritt)](#leveransstatus-webhooks-valfritt): Spåra Delivered-, Read- och Failed-kvitton från Meta.
- [Felsökning](#felsökning): Vanliga Meta WhatsApp-fel och hur du löser dem.
:::

## Så fungerar det

```mermaid title="Utskick av larm och valfria leveransuppdateringar via Meta WhatsApp"
flowchart TB
    oneuptime["OneUptime"] -->|"Utgående HTTPS<br/>(mallmeddelande)"| meta["Meta Graph API"]
    meta --> responder["Jourpersonalens WhatsApp"]
    meta -.->|"Valfri signerad webhook<br/>(Delivered / Read / Failed)"| oneuptime
```

Alla utgående larm och verifieringskoder skickas över utgående HTTPS från OneUptime till `graph.facebook.com`. Meta kräver en godkänd mall för varje företagsinitierat WhatsApp-meddelande. Leveransstatus-webhooks är valfria: utan dem skickas larm som vanligt, och med dem registrerar OneUptime `Delivered`, `Read` och `Failed` i WhatsApp-loggar och jourtidslinjer.

## Anslut Meta WhatsApp

:::steps
### Skapa en System User-token i Meta Business Manager

Logga in på [Meta Business Manager](https://business.facebook.com/), öppna **Business Settings → Accounts → WhatsApp Accounts** och välj kontot som äger ditt godkända avsändarnummer. Under **Business Settings → Users → System Users** skapar du en **Admin**-systemanvändare, tilldelar den till WhatsApp Business-kontot och genererar en permanent token med behörigheterna `whatsapp_business_messaging` och `whatsapp_business_management`.

### Kopiera Access Token och Phone Number ID

Kopiera den permanenta **Access Token** och det numeriska **Phone Number ID** för ditt avsändarnummer från Meta WhatsApp Manager. Se till att kopiera det numeriska **Phone Number ID**, inte själva det formaterade telefonnumret.

### Anslut i Administrationspanelen

Öppna **Inställningar → WhatsApp** i Administrationspanelen, klistra in **Access Token** och **Phone Number ID** och klicka på **Connect WhatsApp**.

OneUptime verifierar båda uppgifterna live mot Meta Graph API innan de sparas. Om servern inte når `graph.facebook.com` när du sparar klickar du på **Save credentials without verifying** under **Connect WhatsApp**.
:::

## Godkänn meddelandemallar

Meta blockerar alla WhatsApp-mallmeddelanden tills en mall med exakt namn, språk (`en`) och variabelplatshållare har godkänts i [Meta WhatsApp Manager](https://business.facebook.com/wa/manage/message-templates/).

Börja med dessa två grundläggande mallar:

| Mallnamn | Kategori | Används för |
| --- | --- | --- |
| `oneuptime_test_notification` | Utility | **Send Test Message** under **Administrationspanel → Inställningar → WhatsApp** |
| `oneuptime_verification_code` | Authentication | 6-siffriga verifieringskoder när jourpersonal lägger till ett WhatsApp-nummer |

På **Administrationspanel → Inställningar → WhatsApp** visas båda grundmallarna i kortet **Message Templates** med kopieringsknappar för namn och brödtext. Klicka på **Browse All Templates** för att söka och kopiera alla jour- och ägarmallar.

### Kontrollera godkännandestatus live

Expandera **More settings**, klicka på **Edit Meta IDs** och spara ditt numeriska **Business Account ID** (WABA ID) från **Business Settings → Business Info** (eller **Business Settings → WhatsApp Accounts → Settings**). Klicka sedan på **Check Approval Status** i **Message Templates** för att hämta Approved, Pending, Missing och Rejected direkt från Meta Graph API.

## Skicka ett testmeddelande

:::steps
### Bekräfta att testmallen är godkänd

Kontrollera att `oneuptime_test_notification` är godkänd i Meta WhatsApp Manager.

### Skicka testet

Under **Send Test Message** anger du ett mottagarnummer i fullständigt internationellt E.164-format (till exempel `+11234567890`) och klickar på **Send Test Message**. Bekräfta att meddelandet kommer fram i WhatsApp.
:::

## Aktivera WhatsApp för projekt

:::steps
### Slå på WhatsApp i varje projekt

WhatsApp startar avstängt i alla nya projekt. En Projektägare, en **Billing Admin** eller någon med **Manage Billing** slår på **WhatsApp** i **Projektinställningar → Aviseringar → Aviseringskanaler**. En Projektadministratör kan inte ändra reglaget.

### Jourpersonal lägger till och verifierar sina nummer

Teammedlemmar öppnar **Användarinställningar → Aviseringsmetoder → WhatsApp**, klickar på **Add WhatsApp Number** och anger den 6-siffriga verifieringskoden som skickas via `oneuptime_verification_code`.

### Välj händelser och jourregler

Verifieringen lägger direkt till standardjourregler. Jourpersonal väljer vilka uppdateringar som kommer på WhatsApp under **Användarinställningar → Aviseringsinställningar** och anpassar stegen under **Användarinställningar → Så når man mig**.
:::

## Leveransstatus-webhooks (valfritt)

Larm och verifieringskoder fungerar utan webhooks. Om servern nås över publik HTTPS och du vill att Meta rapporterar `Delivered`, `Read` och `Failed` till OneUptime:

:::steps
### Generera Verify Token och spara App Secret

På **Administrationspanel → Inställningar → WhatsApp** expanderar du **More settings** längst ned på sidan. Klicka på **Generate Verify Token** så att OneUptime skapar och sparar en stark **Webhook Verify Token**. Öppna sedan [Meta for Developers](https://developers.facebook.com/apps/), kopiera **App Secret** från **Settings → Basic** och spara det via **Edit Webhook Settings**.

### Prenumerera i Meta for Developers

I din Meta-app öppnar du **WhatsApp → Configuration → Webhooks** och klickar på **Configure**. Klistra in **Webhook Callback URL** (`https://<your-host>/api/notification/whatsapp/webhook`) och din **Webhook Verify Token**, skicka in för verifiering och prenumerera på fältet `messages`.
:::

OneUptime kontrollerar rubriken `X-Hub-Signature-256` på varje inkommande `POST /api/notification/whatsapp/webhook`-anrop med ditt **App Secret** och avvisar osignerade eller ogiltiga anrop. Se [Bakom en VPN eller brandvägg](/docs/self-hosted/behind-a-firewall#whatsapp) för brandväggsnoter.

## Felsökning

:::details "Meta rejected this access token" eller utgångna token-fel
Tillfälliga tokens från Metas API Setup-sida går ut efter 24 timmar. Generera en permanent token för en **Admin** System User i Meta Business Manager med behörigheterna `whatsapp_business_messaging` och `whatsapp_business_management` och klicka på **Edit Credentials** för att uppdatera den.
:::

:::details "Template name does not exist in the translation" vid testutskick
Skapa `oneuptime_test_notification` (språk `en`) i Meta WhatsApp Manager och vänta på Metas godkännande. Spara ditt **Business Account ID** och klicka på **Check Approval Status** för att bekräfta att Meta anger den som **Approved**.
:::

:::details Teammedlemmar kan inte lägga till ett WhatsApp-nummer i ett projekt
WhatsApp startar avstängt i varje projekt. Be en Projektägare, en **Billing Admin** eller någon med **Manage Billing** att slå på **WhatsApp** under **Projektinställningar → Aviseringar → Aviseringskanaler**.
:::

:::details Leveransstatus stannar på "Sent" i stället för "Delivered" eller "Read"
Expandera **More settings** på **Administrationspanel → Inställningar → WhatsApp** och bekräfta att både **Webhook Verify Token** och **App Secret** är inställda, att servern nås via publik HTTPS på `/api/notification/whatsapp/webhook` och att din Meta-app prenumererar på webhook-fältet `messages`.
:::

## Nästa steg

:::cards
- [Aviseringsmetoder](/docs/notifications/notification-methods): Hur jourpersonal lägger till och verifierar WhatsApp-nummer.
- [Bakom en VPN eller brandvägg](/docs/self-hosted/behind-a-firewall#whatsapp): Håll OneUptime borta från det publika internet medan du skickar WhatsApp-larm.
- [Mätvärden för aviseringsleverans](/docs/self-hosted/notification-delivery-metrics): Mät leveransgrader och fel för WhatsApp.
- [Telegram-integration](/docs/self-hosted/telegram-integration): Anslut en Telegram-bot tillsammans med WhatsApp.
:::
