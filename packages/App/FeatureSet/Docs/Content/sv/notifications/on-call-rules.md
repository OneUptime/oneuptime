# Så når man mig

Dina jourregler avgör hur ett larm når dig: vilka av dina aviseringsmetoder OneUptime försöker med, och hur lång tid efter att larmet startade. Varje typ av larm har egna regler, en uppsättning per allvarlighetsgrad, så att en kritisk incident kan ringa dig direkt medan ett lågt larm väntar på ett e-postmeddelande. Du ställer in dem under **Användarinställningar → Så når man mig**.

> [!NOTE]
> De här reglerna är bara dina. **Jourregler** under **Incidenter → Regler** och **Larm → Regler** är något annat: de avgör vilka jourpolicyer en ny incident eller ett nytt larm kör.

:::cards
- [Så når ett larm dig](#så-når-ett-larm-dig): Dina regler för ett larm, steg för steg.
- [En ordning för allt](#en-ordning-för-allt): Stegen varje larm provar, inställda en gång.
- [Reglerna du börjar med](#reglerna-du-börjar-med): Vad varje verifierad metod lägger till, och hur du skalar ned det.
- [Lägg till en regel](#lägg-till-en-regel): En metod och en väntetid för en allvarlighetsgrad.
- [Push-regler](#push-regler): Ta dig igenom tyst läge, och upprepa tills någon bekräftar.
:::

## Så når ett larm dig

En jourpolicy larmar dig när en av dess eskaleringsregler nämner dig, ett team du är med i eller ett schema där du har jour. OneUptime går då igenom dina regler för den typen av larm och dess allvarlighetsgrad: varje regel utlöses via sin egen metod när dess väntetid har gått, räknat från larmets start. Att bekräfta incidenten eller larmet, från vilket meddelande som helst eller i OneUptime, stoppar varje regel som ännu inte har utlösts.

```mermaid title="Ett kritiskt larm, tre regler, tills du bekräftar"
flowchart TB
    page["En kritisk incident<br/>larmar dig"] --> first["Direkt:<br/>push-avisering"]
    first --> second["Efter 5 minuter:<br/>SMS"]
    second --> third["Efter 10 minuter:<br/>telefonsamtal"]
    ack["Du bekräftar"] -.->|"stoppar resten"| third
```

De flesta meddelanden kan bekräfta larmet: e-post, SMS och meddelanden i WhatsApp, Telegram, Slack, Microsoft Teams och Mattermost har en bekräftelselänk, och ett samtal ber dig trycka 1. Kan du inte ta ett larm kan du eskalera det från samma meddelanden, och ett samtal ber dig trycka 2: policyn larmar nästa nivå direkt, och du larmas inte om det igen. Se [Eskalera ett larm](/docs/on-call/escalation-rules#eskalera-ett-larm). Varje larm du får finns under **Användarinställningar → Jourlarm och samtal → Jourloggar**, där **Visa tidslinje** visar varje skickat meddelande och vad som hände med det, så som dess aviseringslogg säger det: **Levererade** för ett SMS som operatören har levererat, **Läst** för ett WhatsApp-meddelande som du har öppnat, och **Ringer** medan ett samtal fortfarande ringer.

I en larmstorm kan ditt projekt hålla inne sms och samtal när du har fått så många som det tillåter, och i stället skicka en enda sammanfattning till dig: se [Begränsa sms och samtal i en larmstorm](/docs/on-call/policies#begränsa-sms-och-samtal-i-en-larmstorm).

### Vad ett samtal säger

Ett samtal säger vem det kommer från, vad som har hänt, hur allvarligt det är och vilket nummer det har, sedan vilken knapp som gör vad och till sist titeln. Du kan trycka på en knapp när som helst, även medan samtalet fortfarande talar. Trycker du inte på någon säger samtalet detaljerna och knapparna en gång till, väntar i 10 sekunder och lägger på, och larmet förblir obekräftat:

```text
This is a call from Acme Production.
A new Critical Incident has been created: I N C 42.
Press 1 to acknowledge, or 2 to escalate.
Checkout API is down for customers in Europe.
(5 seconds)
A new Critical Incident has been created: I N C 42.
Checkout API is down for customers in Europe.
Press 1 to acknowledge, or 2 to escalate.
(10 seconds)
You did not press a key, so this incident is not acknowledged. Good bye.
```

Trycker du på en knapp som samtalet inte erbjöd, till exempel 3, # eller *, säger samtalet "That key does nothing." och ber dig trycka igen. Det frågar igen högst två gånger, lika många gånger som det säger knapparna när du inte trycker på någon; därefter avslutar ett tryck på fel knapp samtalet, och larmet förblir obekräftat. Knapparna 1 och 2 fungerar som de alltid har gjort. Ett samtal genom er egen [SIP Voice Gateway](/docs/self-hosted/air-gapped-sms-and-calls) erbjuder även 3, som löser det som larmet gäller.

Samtalet nämner ditt projekt. Ett samtal som inte hör till ett projekt, till exempel en verifieringskod, nämner OneUptime eller det namn som din självhostade installation använder. En titel på mer än ungefär 100 tecken kortas efter ett helt ord, och OneUptime sparar hela titeln. Bokstäverna i ett nummer som `INC-42` sägs en i taget, så att rösten aldrig läser dem som ett ord.

En Projektägare eller Projektadministratör kan välja vad samtal säger i stället för titeln, i **Meddelande för samtal**, hopfällt under **Fler inställningar** på **Projektinställningar → Aviseringar → Aviseringskanaler**. Ett meddelande kan säga incidentens eller larmets `{{title}}`, `{{severity}}`, `{{resourcesAffected}}`, `{{state}}`, `{{number}}` och `{{description}}`: med `{{severity}} on {{resourcesAffected}}. {{title}}.` säger samtalet ovan "Critical Incident on Checkout API, payments-db. Checkout API is down for customers in Europe." efter knapparna, och igen tillsammans med dem. Resten av samtalet, från vem det kommer från till knapparna och avskedet, förblir OneUptimes, på samtalets språk; meddelandet sägs som du skriver det. En mening som nämner något som incidenten eller larmet inte har, till exempel en beskrivning, hoppas över, och finns inget kvar att säga säger samtalet titeln. Ett samtal säger upp till 150 tecken av meddelandet och 100 av varje enskilt värde, kortat efter ett helt ord, och utelämnar webbadresser. Kortet visar samtalet för en exempelincident medan du skriver. Via API:et är meddelandet projektets `callMessageTemplate`.

Ett samtal är på det språk du använder OneUptime på när Twilio-kontot som det går ut genom talar med en av OneUptimes röster: allt det säger, svaren på dina knapptryck inräknade, med en röst på ditt språk, en kvinnoröst om kontots röst är en kvinnoröst och en mansröst om den är en mansröst. Knapparna är desamma: 1 för att bekräfta, 2 för att eskalera. Ett samtal via ett konto som behåller sin standardröst är på engelska, och det är också ett samtal till någon som använder OneUptime på persiska, som ingen röst talar: se [Rösten som samtalen använder](/docs/self-hosted/twilio-integration#rösten-som-samtalen-använder).

Samtalet som verifierar ditt telefonnummer är också på ditt språk: det säger sin kod en siffra i taget, med en paus mellan siffrorna, tre gånger. Detsamma gäller SMS:et med din verifieringskod: koden står i slutet som vanliga siffror, och det ryms i ett enda SMS oavsett språk. Ett samtal via installationens egen [SMS- och samtalsgateway](/docs/self-hosted/sms-and-call-gateway) får sina ord på ditt språk, och gatewayen väljer rösten.

## En ordning för allt

**Användarinställningar → Så når man mig** öppnas med din ordning: numrerade steg som varje larm provar i tur och ordning, för incidenter, larm och episoder av alla allvarlighetsgrader. Varje steg är en tidpunkt, till exempel direkt eller efter 5 minuter, med de metoder som går ut tillsammans då. Ett senare steg går bara ut om ingen har bekräftat larmet innan dess.

:::steps
### Lägg till ett sätt att nå dig

Klicka på **Lägg till** vid ett steg för att skicka en av dina verifierade metoder vid stegets tidpunkt, eller på **Lägg till steg** för att börja ett nytt steg efter det sista. Ett nummer eller en adress som fortfarande väntar på sin kod står under **Inte verifierad än**, med **Verifiera**. Ett nummer för SMS eller samtal som en administratör har lagt till åt dig kan hamna i ett steg innan du verifierar det, markerat **Ej verifierad**, om din server tillåter det: se [En kollegas regler](#en-kollegas-regler). Utan att lämna sidan skickar **Lägg till din telefon** under stegen en kod till ditt nummer, och när det är verifierat larmar numret dig via SMS och telefonsamtal; **Använd den här webbläsaren** och **Skaffa appen** lägger till push på samma sätt.

### Välj när den används

Klicka på ett stegs tidpunkt, till exempel **Direkt**, och välj en annan, upp till en timme: hela steget flyttas. Ett push-steg säger också hur det låter och om det upprepas: se [Push-regler](#push-regler).

### Spara den

Klicka på **Spara ändringar**, som visas så snart något har ändrats. Det skriver samma regler i varje kort på varje flik: de regler du skulle lägga till i varje kort för hand.
:::

**Testa dina larm**, längst ned på sidan, skickar ett testlarm till dig genom dem. Under **Allvarlighetsgrad** väljer du vilka av dem du vill testa: reglerna för incidenter, incidentepisoder, larm eller larmepisoder med en viss allvarlighetsgrad.

När din server inte kan skicka e-post, sms eller telefonsamtal just nu är ett steg av det slaget märkt **Skickas inte just nu**, och sidan säger en gång vem som kan konfigurera det.

När en allvarlighetsgrad förtjänar något annat öppnar **Annorlunda för vissa allvarlighetsgrader**, knappen bredvid rubriken, flikarna och korten som beskrivs nedan. Ett kort som avviker från din ordning är märkt **Avviker från ordningen**. Sidan öppnas fortfarande på dina steg och visar under dem varje kort som avviker och vad det gör i stället. **Spara ändringar** låter de korten vara som de är; **Använd den här ordningen för alla allvarlighetsgrader**, sist i listan, ger dem också din ordning, efter att ha nämnt de kort som förlorar sin avvikelse. En allvarlighetsgrad som ditt projekt har arkiverat behåller sina egna regler.

En jourpolicy bestämmer vem som larmas och när dess nästa nivå kommer. Hur du nås är den här ordningen, för varje policy som larmar dig.

## De fyra flikarna

**Användarinställningar → Så når man mig** har en flik för varje typ av larm. Varje flik har ett kort per allvarlighetsgrad, med det namn och den färg som ditt projekt har gett den:

| Flik | Larm för | Kort för |
| --- | --- | --- |
| **Incidenter** | Incidenter | Allvarlighetsgrader för incidenter |
| **Incidentepisoder** | Episoder som samlar incidenter | Allvarlighetsgrader för incidenter |
| **Larm** | Larm | Allvarlighetsgrader för larm |
| **Larmepisoder** | Episoder som samlar larm | Allvarlighetsgrader för larm |

En episod larmar dig genom sina egna jourpolicyer, separat från incidenterna eller larmen i den, så dess regler har en egen flik. Sidans adress anger den öppna fliken, till exempel `/dashboard/{projectId}/user-settings/on-call-rules?type=alerts`; de andra värdena är `incident-episodes` och `alert-episodes`, och utan `type` öppnas sidan på **Incidenter**.

En allvarlighetsgrad som ditt projekt har arkiverat kommer efter de andra, markerad med **Arkiverad**, så länge du har regler för den: Incidenter och larm som fortfarande har den larmar dig enligt dem. Du kan ändra eller ta bort de reglerna, men inte lägga till nya.

## Reglerna du börjar med

Varje metod som du verifierar får en regel på varje kort på varje flik, skickad så snart du larmas. Din inloggnings-e-post har dem sedan dagen du gick med, så att ett larm alltid når dig. Verifiera ett telefonnummer för SMS, så skickar varje larm också ett SMS till dig. En allvarlighetsgrad som du har stängt av med avsikt förblir avstängd. När ditt projekt har en standardordning följer en metod som du verifierar den i stället: se [Standardordningen](#standardordningen).

Det är en säker början, och oftast för mycket. Skala ned det till vad varje allvarlighetsgrad förtjänar:

| Allvarlighetsgrad | En rimlig uppsättning |
| --- | --- |
| Kritisk | Push direkt, ett samtal efter 5 minuter |
| Allvarlig | Push direkt, ett SMS efter 10 minuter |
| Mindre eller låg | Ett e-postmeddelande direkt |

Dina egna regler har inga tysta timmar: håll låga allvarlighetsgrader på e-post, eller på en push-regel inställd på **Normal**, så att de aldrig väcker dig. För att låta larmet för en låg allvarlighetsgrad vänta på arbetstid för alla ställer du jourregeln som larmar på **Endast under arbetstid**: se [Jourregler](/docs/alerts/settings#jourregler).

## Standardordningen

Ett projekt kan ha en standardordning: hur en medlem larmas när den verifierar ett sätt att nås på. En Projektägare eller Projektadministratör ställer in den i **Standardordning för nya medlemmar**, hopfälld under **Fler inställningar** på **Projektinställningar → Aviseringar → Aviseringskanaler**, med kanaler i stället för någons egna enheter: till exempel push direkt och ett telefonsamtal efter 5 minuter.

Med en standardordning får en metod som du verifierar en regel vid varje steg i sin kanal, på varje kort på varje flik, och en kanal som ordningen utelämnar får ingen. Regler som du redan har ändras aldrig, och ett larm som inte hittar någon regel faller fortfarande tillbaka på dina verifierade metoder.

För att ge den till medlemmar som redan har regler använder en administratör **Använd standardordning** på sidan Beredskap: se [Använd standardordningen](/docs/on-call/readiness#använd-standardordningen). Var och en av dem får ett e-postmeddelande.

För att följa den själv klickar du på **Börja från projektets standardordning**, bredvid **Annorlunda för vissa allvarlighetsgrader**. Dina steg blir standardens, med dina egna verifierade metoder, eller ett nummer markerat **Ej verifierad** om din server tillåter det: ett sätt som ännu inte kan nå dig utelämnas och nämns, och du behåller dina egna steg i stället. Ingenting ändras förrän du klickar på **Spara ändringar**.

**Telefon för personer i jour**, bredvid, ber alla i jour att ha ett verifierat nummer för SMS, telefonsamtal eller WhatsApp, eller ett nummer för SMS eller samtal markerat **Ej verifierad** om din server tillåter det. Så länge du inte har något säger den här sidan det ovanför **Lägg till din telefon**, och Beredskap och Inställningarnas hälsa nämner dig. Ingen blir utelåst.

## Lägg till en regel

:::steps
### Öppna kortet

Gå till **Användarinställningar → Så når man mig**, öppna fliken för typen av larm och hitta kortet för allvarlighetsgraden.

### Välj metoden

Klicka på **Lägg till aviseringsregel**. Välj under **Aviseringsmetod** en av dina verifierade metoder; en metod som du inte har verifierat erbjuds inte, utom ett nummer för SMS eller samtal som en administratör har lagt till, om din server tillåter det: under namnet står **Tillagd av administratör · Aktiv (Ej verifierad)**.

### Välj hur en push låter

För en telefon väljer du under **Push-avisering** antingen **Kritiskt larm** eller **Normal**. För alla push-enheter väljer du **Upprepa tills bekräftad**. Se [Push-regler](#push-regler).

### Ställ in väntetiden

Välj **Avisera mig efter**: **Omedelbart**, **5 minuter**, **10 minuter**, **15 minuter**, **30 minuter** eller **1 timme**. Klicka sedan på **Lägg till aviseringsregel** i dialogen.
:::

Kortet listar sina regler i ordning efter väntetid, med **Aviseringsmetod** och **Avisera efter** för var och en.

## Ändra eller ta bort en regel

- **Redigera** på en regels rad ändrar dess väntetid. För att skicka en regel till en annan metod tar du bort den och lägger till en ny.
- Klicka på etiketten under metoden på en push-regel för att växla mellan **Kritiskt larm** och **Normal**, eller för att ändra hur ofta den upprepas. Det sparas direkt.
- **Ta bort** frågar först, och berättar om allvarlighetsgraden blir utan regel. En allvarlighetsgrad utan regel faller tillbaka på dina verifierade metoder; se [När en allvarlighetsgrad saknar regel](#när-en-allvarlighetsgrad-saknar-regel).

## Push-regler

En regel som larmar en telefon bestämmer hur dess push låter:

| Val | Vad telefonen gör |
| --- | --- |
| **Kritiskt larm** | Ringer även när telefonen är på ljudlöst eller i Stör ej, när Critical On-Call Alerts är påslaget i appen OneUptime On-Call. En ny telefonregel börjar här. |
| **Normal** | Följer telefonens inställningar för ljud, ljudlöst och Stör ej. |

En push-regel, för en telefon eller en webbläsare, kan också skicka sin push igen tills någon bekräftar: **Upprepa inte**, standardvalet, eller **Varje minut**, **Varannan minut**, **Var 3:e minut**, **Var 5:e minut**, **Var 10:e minut**, **Var 15:e minut** eller **Var 30:e minut**. Den upprepas upp till 10 gånger till och stoppar så snart incidenten, larmet eller episoden har bekräftats. Ett larm som fortsätter efter en bekräftelse, som ett nytt larm, upprepas tills någon det har larmat svarar eller incidenten, larmet eller episoden är löst: [När flera policyer larmar](/docs/on-call/policies#när-flera-policyer-larmar) räknar upp dem. Se [Kritiska jourlarm](/docs/self-hosted/push-notifications#kritiska-jourlarm-åsidosätter-tyst-läge).

## När en allvarlighetsgrad saknar regel

En allvarlighetsgrad som ditt projekt lägger till senare får regler inom några minuter, skapade utifrån de val du redan har gjort på den fliken: samma metoder, efter samma väntetider, och en push som låter och upprepas på samma sätt. Hade du inga regler på den fliken får den din verifierade e-post, direkt. När ditt projekt har en standardordning följer din e-post den i stället: se [Standardordningen](#standardordningen).

Ett larm som ändå inte hittar någon regel skickas till dina verifierade metoder i alla fall, och du får ett e-postmeddelande om det; se [När ingen regel matchar](/docs/notifications/index#när-ingen-regel-matchar).

:::details Stäng av en allvarlighetsgrad med avsikt
API:et kan spara en avregistreringsregel, med `isOptOut` satt och utan metod: då larmas du inte alls för den typen av larm och den allvarlighetsgraden, och ingenting tar över. Raden visar **Tystad – aviseringar avstängda för den här regeln**, och att ta bort den slår på larmen igen. Tills du tar bort den får en metod som du verifierar senare ingen regel där. En allvarlighetsgrad som läggs till senare blir också tyst när varje regel du har på den fliken är en avregistrering.
:::

:::details Stäng av reservlösningen för ett helt projekt
En Projektägare, eller någon med **Manage Billing**, kan ställa in projektets `disableOnCallNotificationFallback` via API:et. Ett larm som inte hittar någon regel levereras då inte, och dess logg säger att användaren ska lägga till regler under **Användarinställningar → Så når man mig**.
:::

## En kollegas regler

Projektägare och Projektadministratörer kan se och ändra samma sida för alla i projektet: under **Användare** öppnar de personen och sedan **Så når man mig** i avsnittet **Jour**. **Beredskap**, bredvid, visar om varje allvarlighetsgrad når personen. När någon annan lägger till, ändrar eller tar bort dina regler får du ett e-postmeddelande om det, och varje ändring finns i projektets granskningslogg.

De kan också lägga till ett nummer för SMS eller samtal åt någon, under **Aviseringsmetoder** bredvid. Bara ägaren kan verifiera det, men administratören för en självhostad server kan låta ett larm nå det redan innan dess: se [Verifiera teammedlemmarnas telefonnummer](/docs/self-hosted/twilio-integration#5-verifiera-teammedlemmarnas-telefonnummer). Numret kan då hamna i ett steg utan att vänta, markerat **Ej verifierad** där det väljs och i sitt steg, och så snart ägaren verifierar det försvinner markeringen och stegen som nämner det blir kvar som de är. Med den inställningen avstängd, som den alltid är på OneUptime Cloud, når ett larm ett nummer först när det är verifierat, och ett steg som fortfarande nämner ett overifierat nummer är också markerat **Ej verifierad**, med skälet till att det inte skickas.

## Felsökning

:::details Min telefon var tyst vid ett kritiskt larm
Kontrollera att regelns push är **Kritiskt larm** och inte **Normal**, och att **Kritiska larm** är påslaget för telefonen under **Användarinställningar → Aviseringsmetoder**, på fliken **Push-aviseringar**.
:::

:::details Jag larmas två gånger för varje incident
Varje verifierad metod har en regel för varje allvarlighetsgrad, skickad direkt. Ta bort reglerna du inte vill ha, eller ge dem en väntetid. En incident i en episod kan larma dig en gång för incidenten och en gång för episoden, via två policyer.
:::

:::details Jag fick ett e-postmeddelande fast min regel säger SMS
Larmet hittade ingen regel för sin typ eller allvarlighetsgrad och föll tillbaka på dina kostnadsfria metoder: lägg till regeln på rätt flik och rätt kort. Eller så var e-postmeddelandet en uppdatering om något du äger, och den följer **Aviseringsinställningar**, inte dina regler. Dina **Jourloggar** listar bara larm.
:::

## Nästa steg

:::cards
- [Aviseringsmetoder](/docs/notifications/notification-methods): Lägg till och verifiera metoderna som dina regler pekar på.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Hur en jourpolicy larmar personer, nivå för nivå.
- [Push-aviseringar](/docs/self-hosted/push-notifications): Kritiska larm, larmljud och upprepningar på telefoner.
- [Så når OneUptime dig](/docs/notifications/index): Hur metoder, regler och inställningar hänger ihop.
:::
