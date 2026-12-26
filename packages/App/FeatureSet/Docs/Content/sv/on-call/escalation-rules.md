# Eskaleringsregler

En jourpolicy larmar personer i nivåer. Varje eskaleringsregel är ett nivå: vem som larmas och hur länge det väntas på att någon bekräftar innan nästa nivå larmas. En policys regler visas i ordning på dess sida **Eskaleringsregler**.

> [!TIP]
> Ny här? Följ guiden först: [Bli larmad via samtal, SMS eller push](/docs/guides/paging).

```mermaid title="En jourpolicy larmar nivå för nivå tills någon bekräftar"
flowchart TB
    trigger["Incident eller larm"] --> level1["Level 1 larmar"]
    level1 --> ack1{"Bekräftat<br/>i tid?"}
    ack1 -->|"Ja"| stop["Larmandet slutar"]
    ack1 -->|"Nej"| level2["Level 2 larmar"]
    level2 --> ack2{"Bekräftat<br/>i tid?"}
    ack2 -->|"Ja"| stop
    ack2 -->|"Nej, sista nivån"| repeat{"Upprepa policyn?"}
    repeat -->|"Ja"| level1
    repeat -->|"Nej"| done["Policyn slutar"]
```

:::cards
- [Vem som larmas först](#vem-som-larmas-först): Skapa en policy med dess första nivå.
- [Lägg till en eskaleringsregel](#lägg-till-en-eskaleringsregel): Lägg till nästa nivå, steg för steg.
- [Så larmar nivåerna personer](#så-larmar-nivåerna-personer): Tider, upprepningar och hur varje person nås.
- [Nästa person i rotationen](#eskalera-till-nästa-person-i-rotationen): Larma backupen för den som har jour, från samma rotation.
- [Eskalera ett larm](#eskalera-ett-larm): Kan du inte ta ett larm? Låt nästa nivå larmas direkt.
- [API och Terraform](#skapa-regler-med-apiet-eller-terraform): Skapa policyer och regler som kod.
:::

## Vem som larmas först

När du skapar en jourpolicy på sidan **Jourpolicyer** frågar formuläret efter dess **Namn** och **Vem larmas först?**. Frågan använder samma väljare som **Avisera**: jourscheman, team och personer, så många du behöver. De du väljer blir policyns första eskaleringsregel, **Level 1**, som väntar **30 minuter** på en bekräftelse innan nästa nivå larmas.

:::steps
1. Gå till **Jour** > **Jourpolicyer** och klicka på **Skapa jourpolicy**.
2. Ange ett **Namn**.
3. Klicka på **Lägg till mottagare** under **Vem larmas först?** och välj de jourscheman, team och personer som ska larmas först.
4. Klicka på **Skapa jourpolicy**. Den nya policyn öppnas sedan på sin sida **Eskaleringsregler**, där du kan lägga till fler nivåer.
:::

**Vem larmas först?** är valfritt. Lämnar du det tomt börjar policyn utan eskaleringsregler: den larmar ingen förrän du lägger till en, och dess översikt säger det. Beskrivningen och etiketterna finns under **Fler fält**. Frågan ställs bara till dem som får lägga till eskaleringsregler.

## Lägg till en eskaleringsregel

:::steps
### Öppna policyns eskaleringsregler

Öppna jourpolicyn, välj **Eskaleringsregler** i dess sidomeny och klicka på **Lägg till eskaleringsregel**. Dialogen är en kort sida. Den säger vilken nivå i policyn regeln lägger till.

### Välj vem som ska aviseras

Klicka på **Lägg till mottagare** under **Avisera**, sök och välj så många jourscheman, team och personer som den här nivån ska larma. Lägg till minst en.

| Mottagare | Vem som larmas när nivån körs |
| --- | --- |
| Ett **jourschema** | Den som har jour i det när nivån körs, inte en fast person. |
| Ett jourschemas **Nästa i rotationen** | Personen efter den som har jour i det, från samma rotation. Se [Eskalera till nästa person i rotationen](#eskalera-till-nästa-person-i-rotationen). |
| Ett **team** | Alla medlemmar i teamet. |
| En **person** | Den personen, direkt. |

### Ange hur länge det ska väntas

**Eskalera efter (i minuter)** är hur länge det väntas på en bekräftelse innan nästa nivå larmas. Den börjar på **30 minuter**; ändra den till det som passar nivån.

![Dialogen ”Lägg till eskaleringsregel” för en policy med en nivå, med ”Larmas efter (i minuter)” markerad](screen:escalation-rule-paged-after)

En regel som läggs till efter den första frågar i stället **Larmas efter (i minuter)**: hur länge nivån före den väntar på en bekräftelse innan den här larmas. Den börjar på den nivåns väntetid och sparas som den; den nya nivån väntar själv 30 minuter tills du lägger till en efter den. Den som får lägga till regler men inte ändra dem får **Eskalera efter (i minuter)**, och dialogen säger när den nya nivån larmas.

### Ge regeln ett namn, om du vill

Allt annat finns under **Fler fält**, hopfällt tills du öppnar det:

- **Namn**: valfritt. En regel som du inte namnger får sitt nivås namn: den första regeln i en policy är **Level 1**, den andra **Level 2** och så vidare. Namnfältet visar det namn regeln får.
- **Beskrivning**: valfria anteckningar, till exempel vem den här nivån larmar och varför.

Hopfälld nämner rubriken för **Fler fält** de två och visar dem som regeln har: en beskrivning eller ett eget namn.

### Skapa regeln

Klicka på **Skapa regel**. Regeln läggs till under de andra, som policyns nästa nivå.
:::

## Så larmar nivåerna personer

När en incident eller ett larm når policyn larmar **Level 1** sina mottagare direkt. Om ingen bekräftar inom väntetiden larmas **Level 2**, och så vidare nedåt i listan. När den sista nivåns väntetid har gått utan bekräftelse börjar policyn om från **Level 1** om dess **Upprepningspolicy** (under reglerna) säger att den ska upprepas, så många gånger som den tillåter, och annars slutar den. Att bekräfta eller lösa incidenten eller larmet stoppar larmandet på vilken nivå som helst. Den som larmas och inte kan ta det kan eskalera larmet, och nästa nivå larmas utan att vänta: se [Eskalera ett larm](#eskalera-ett-larm).

En incident, ett larm eller en episod som skapas redan bekräftad eller löst — registrerad i efterhand — kör ingen av sina policyer: ingen larmas, och dess feed säger det och nämner dem vid namn. Se [Deklarerad redan bekräftad eller löst](/docs/incidents/declaring-incidents#deklarerad-redan-bekräftad-eller-löst).

En nivå som inte har någon att larma när den nås hoppas över direkt: nästa nivå larmas genast, utan att vänta. Det är en nivå utan mottagare, och en nivå vars mottagare inte ger någon att larma just då: ett team utan medlemmar, ett schema där ingen har jour, eller personer som är borta utan någon som täcker upp, har lämnat projektet eller inte kan nås alls. När ingen nivå har någon att larma slutar policyn direkt och upprepas inte.

En nivå där inget av larmen levererades hoppas också över direkt. När operatören, push-tjänsten eller e-posttjänsten rapporterar att varje larm som en nivå skickade misslyckades (ett sms som inte levererades, ett samtal som misslyckades, en push-avisering som telefonen aldrig fick, ett e-postmeddelande som studsade) och de personer den larmade inte har något kvar att skicka, larmas nästa nivå genast, utan att vänta ut nivåns väntetid. Incidentens eller larmets flöde säger det. Nivån väntar som tidigare när något av dess larm fortfarande kan nå någon:

- ett larm som inte har rapporterats än, eller som fortfarande skickas;
- ett e-postmeddelande som e-postservern tog emot, om inte serverns egen e-posttjänst rapporterar att det studsade, vilket den gör när den är konfigurerad för det: se [Läs studsar och spamklagomål](/docs/emails/email-providers#läs-studsar-och-spamklagomål). Om ett e-postmeddelande som skickats via ett projekts egen SMTP-server kommer aldrig någon rapport, så det räknas som levererat;
- ett samtal som ringde men inte besvarades: det nådde telefonen;
- en person vars regler fortfarande har något att skicka, till exempel ett samtal efter 5 minuter, eller en avisering som upprepas tills den bekräftas.

Ett meddelande som inte går i väg för att leverantören inte svarar räknas också som misslyckat: policyn går vidare, och OneUptime fortsätter att försöka skicka det tills larmet har besvarats, i högst ett dygn. Policyns sista nivå väntar alltid ut sin väntetid innan policyn börjar om eller stannar, så att en telefon som är avstängd inte larmas igen inom en minut. Larmandet slutar som vanligt när incidenten eller larmet bekräftas eller löses.

För att upprepa en policy klickar du på **Redigera** på kortet **Upprepningspolicy**, väljer **Börja om från Level 1** och anger **Hur många gånger till?**.

### Eskaleringsöversikten

Översikten högst upp på sidan **Eskaleringsregler** visar hela stegen: när varje nivå larmas, vem den larmar och vad som händer efter den sista. En nivå vars mottagare inte alla kan larmas säger det på sitt kort; klicka på etiketten för att se vem och varför. En nivå utan mottagare visar **Hoppades över direkt**, och dess väntetid räknas inte med när nästa nivå larmas.

### Så nås varje person

Varje person som en nivå larmar nås på det sätt som personens egna jourregler säger: **Användarinställningar** > **Så når man mig**, med en flik för incidenter, incidentepisoder, larm och larmepisoder, och ett kort per allvarlighetsgrad som visar vilken aviseringsmetod som prövas och efter hur lång tid. En Projektadministratör kan se och ändra en medlems regler under **Användare** > medlemmen > **Så når man mig**. Se [Så når man mig](/docs/notifications/on-call-rules).

```mermaid title="Vem en nivå larmar och hur varje person nås"
flowchart TB
    subgraph notify["Avisera"]
        direction LR
        schedule["Jourschema"]
        team["Team"]
        user["Person"]
    end
    schedule -->|"den som har jour"| person["Larmad person"]
    team -->|"alla medlemmar"| person
    user -->|"direkt"| person
    person --> rules["Personens jourregler"]
    rules --> methods["Personens aviseringsmetoder"]
```

En användaråsidosättning som gäller för en person skickar personens larm till den som täcker upp för personen i stället. En åsidosättning som inte anger någon som täcker upp hoppar över personen: personen larmas inte, policyns körning visar att personen är borta och till när, och i ett jourschema går vart och ett av personens pass till nästa person i rotationen. Se [Användaråsidosättningar](/docs/on-call/user-overrides).

Varje meddelande är ett som leverantören tar emot, så ett larm går alltid ut. Så här mycket bär varje kanal:

| Kanal | Det längsta meddelandet den bär |
| --- | --- |
| SMS | 1 600 tecken |
| Telefonsamtal | Det som ryms i Twilios samtalsskript på 4 000 tecken |
| Pushavisering | 4 KB, varav titel, text och data tar upp till 3 KB |
| WhatsApp | 1 024 tecken |
| Telegram | 4 096 tecken |

Ett längre meddelande, med en lång titel eller en lång beskrivning som en mall har lagt in, kortas och slutar med en notering om att hela texten finns i OneUptime: "… (truncated — see OneUptime for the full text)". Texten i ett WhatsApp-meddelande är en fast mall, så där kortas i stället de längsta värdena, vart och ett med "…" på slutet. Länkarna i ett meddelande kortas aldrig.

### Vad ett larms sms säger

Ett sms skickas, och debiteras, i delar om 160 tecken. Ett larm via sms skrivs så att det ryms i en del där det går, och säger bara det du behöver på en låst telefon: vem som skickar det, vad som har hänt och den enda länken för att bekräfta larmet eller eskalera det. På en telefon ser det ut så här:

```text
OneUptime: Critical Incident INC-42 in Acme Prod: Checkout API is down.
Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

Det anger allvarlighetsgraden och vad som har hänt (en incident, ett larm eller en episod av någon av dem), dess nummer, projektet och titeln, i den ordningen. När inte allt ryms i en del:

1. Först utelämnas projektet.
2. Sedan kortas titeln och slutar med `...`.

Allvarlighetsgraden, numret och länken kortas aldrig. En titel behåller minst 20 tecken: ryms inte ens det, till exempel med en mycket lång adress eller ett mycket långt produktnamn, tar sms:et en del till och säger allt.

När en policy larmar igen för att en bekräftad incident eller ett bekräftat larm fortfarande inte är löst, säger sms:et det efter numret och projektet, och de orden kortas heller aldrig:

```text
OneUptime: Critical Incident INC-42 in Acme Prod is still not resolved:
Checkout API is down. Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

När någon larmar dig från Slack eller Microsoft Teams, säger sms:et efter `OneUptime:` vem som larmade vem, och de orden kortas heller aldrig:

```text
OneUptime: Alice Kim paged Platform about Critical Incident INC-42
in Acme Prod: Checkout API is down.
Ack or escalate: https://oneuptime.com/l/XJlaZRsd
```

Ett enda tecken utanför sms:ets enkla alfabet gör att hela meddelandet går ut i delar om 70 tecken. Därför skrivs typografiska citattecken och tankstreck som `"`, `'` och `-`, `…` som `...`, och bokstäver som `ç` och `ł` förlorar sina accenter; emojier utelämnas. En titel i en annan skrift, som japanska eller ryska, skickas som den är skriven och tar två delar eller fler.

De andra sms som OneUptime skickar till dig, till exempel om en ändring i en incident du äger eller början på ditt jourpass, börjar också med `OneUptime:` och slutar med `Turn off in User Settings > Notification Settings.`, en mening som utelämnas när det är det som gör att sms:et ryms i en del.

### När ett larm inte skickas

Ett larm som inte skickas säger varför i personens **Jourloggar** (Användarinställningar): raden visar **Fel**, och statusmeddelandet anger orsaken. Det blir inte längre stående på **Skickar**. Meddelandet säger något av detta:

- projektets saldo kunde inte betala för det, och vem som kan fylla på saldot;
- kanalen är avstängd i projektet, och vem som kan slå på den.

Projektägarna får ett e-postmeddelande om det en gång, tills saldot har fyllts på eller kanalen är på igen.

Ett larm som inte nådde OneUptimes aviseringstjänst säger `Could not reach the Notification service to send this (ECONNREFUSED).`, med nätverksfelets kod inom parentesen. Ett larm vars sändning aldrig blev klar, till exempel för att en server startade om under sändningen, säger `Sending did not finish within 15 minutes, so this notification may not have been sent.` Blir sändningen klar ändå ersätter resultatet det meddelandet.

På OneUptime Cloud betalas varje SMS, samtal, WhatsApp- och Telegram-meddelande från projektets saldo på **Projektinställningar > Aviseringar > Aviseringskanaler**: den exakta kostnaden dras från saldot när leverantören tar emot meddelandet, oavsett hur många meddelanden som går ut samtidigt.

- Med **Automatisk påfyllning** påslaget där lägger meddelandet som hittar saldot under tröskeln först till det belopp som automatisk påfyllning är inställd på och debiterar projektets kort; meddelanden som hittar saldot lågt i samma ögonblick debiterar kortet en gång.
- Om debiteringen misslyckas (det finns ingen betalningsmetod eller kortet nekades) försöker automatisk påfyllning med kortet igen en timme senare, och **Aviseringskanaler** säger det högst upp tills dess. Att fylla på saldot för hand, eller att spara automatisk påfyllning igen, försöker direkt.
- Larmen fortsätter att gå ut på det saldo som finns kvar medan automatisk påfyllning inte kan debitera kortet.

> [!IMPORTANT]
> SMS, telefonsamtal, WhatsApp och Telegram är avstängda i ett nytt projekt: på OneUptime Cloud betalas varje meddelande från projektets saldo, och en egen installation behöver först ett Twilio-konto, en SMS- och samtalsgateway eller en Telegram-bot. Så länge en kanal är avstängd kan ingen i projektet lägga till en metod på den. Bara en Projektägare, en **Faktureringsadministratör** eller någon med behörigheten **Manage Billing** kan slå på en, i kortet **Aviseringskanaler** på **Projektinställningar > Aviseringar > Aviseringskanaler** — en Projektadministratör kan inte. Alla andra får veta exakt vem som kan, överallt där en kanal är avstängd: ovanför sin egen lista med metoder på den, i sin checklista för att komma igång och i meddelandet de får när något behöver den.

## Eskalera till nästa person i rotationen

En nivå kan larma nästa person i ett jourschemas rotation: personen efter den som har jour i det. Så kan en policy först larma den som har jour, sedan dennes backup från samma rotation och sedan ett team eller en chef, allt från ett enda schema.

| Nivå | Avisera | Vem som larmas |
| --- | --- | --- |
| **Level 1** | Jourschemat Payments primary | Den som har jour i det, till exempel Alex |
| **Level 2** | Samma jourschemas **Nästa i rotationen** | Personen efter Alex i rotationen, till exempel Sam |
| **Level 3** | Teamet Platform | Alla medlemmar i teamet |

:::steps
1. Se till att policyns första nivå, **Level 1**, aviserar jourschemat.
2. Klicka på **Lägg till eskaleringsregel**, sedan på **Lägg till mottagare**, och välj samma schema under **Nästa i rotationen**. Ange **Larmas efter (i minuter)** och klicka på **Skapa regel**.
3. Lägg till ytterligare en nivå för teamet eller chefen som ska få veta härnäst.
:::

Nästa person bestäms när nivån körs, utifrån schemat som det ser ut då:

- Det är personen efter den som har jour, i den ordning som rotationens personer turas om. Efter den sista personen kommer den första igen.
- Personer som är borta hoppas över, oavsett om någon täcker upp för dem eller inte, och detsamma gäller den som har jour i någon annans ställe.
- Det är alltid någon från samma rotation: med flera lager det lager som den som har jour kommer från. En rotation utan någon annan i, eller där alla andra är borta, har ingen nästa person, och nivån larmar ingen där och säger det.
- När ingen alls har jour i schemat finns det inte heller någon nästa person, och nivån larmar ingen där.

Körningens meddelande i Slack och Microsoft Teams, incidentens feed och **Tidslinje för körningen** visar vem som larmades som nästa i rotationen, och från vilket schema: "Sam Lee (next in the Payments primary rotation)".

> [!TIP]
> Ett schema räcker: det finns inget andra backupschema att hålla i takt med det första, och den frånvaro som dess personer bokar gäller för båda nivåerna.

## Eskalera ett larm

Den som larmas och inte kan ta det, för att hen sover, sitter på ett flyg eller redan arbetar med en annan incident, kan eskalera larmet i stället för att låta det ringa ut. Policyn larmar då nästa nivå direkt, utan att vänta ut nivåns **Eskalera efter (i minuter)**, och hen larmas inte om det igen.

```mermaid title="Ett eskalerat larm flyttar policyn direkt till nästa nivå"
flowchart TB
    page["Level 1 larmar Alex"] --> take{"Kan Alex<br/>ta det?"}
    take -->|"Ja"| ack["Alex bekräftar:<br/>larmandet stoppar"]
    take -->|"Nej"| pass["Alex eskalerar det"]
    pass --> others{"Larmas någon annan<br/>på Level 1 fortfarande?"}
    others -->|"Ja"| wait["Policyn väntar på<br/>dem, som förut"]
    others -->|"Nej"| next["Level 2 larmas<br/>nu"]
```

Varje larm kan eskaleras därifrån det nådde dig:

| Var | Så eskalerar du det |
| --- | --- |
| E-post | Knappen **Escalate**, sedan **Escalate** på sidan den öppnar |
| SMS och WhatsApp | Länken i meddelandet öppnar bekräftelsesidan, som också har **Escalate** |
| Telegram, Slack, Microsoft Teams och Mattermost | Länken "Can't take it? Escalate", sedan **Escalate** på sidan den öppnar |
| Telefonsamtal | Tryck 2. Samtalet säger sedan vad som hände |
| Pushnotis | Tryck på den: incidenten, larmet eller episoden öppnas i OneUptime On-Call-appen, med **Escalate** under sig |
| OneUptime | **Eskalera** högst upp i incidenten, larmet eller episoden, efter dess tillståndsknappar |

Alla vägar utom samtalet frågar innan de gör något och säger vad som kommer att hända, till exempel "This will immediately page Platform leads (Level 2 of 3), without waiting."; i ett samtal är det svaret att trycka 2. Bara den som larmas kan eskalera sitt larm: knappen i OneUptime visas bara för hen, och länken i ett meddelande eskalerar bara det larm den skickades om, för den person den skickades till, i 7 dagar.

Med två eller fler nivåer efter din frågar OneUptime och sidorna som länkarna i ett meddelande öppnar också vilken nivå som ska larmas, under **Eskalera till**, med nästa nivå vald. Låt det vara för att larma nästa nivå som alltid, eller välj en senare nivå för att larma den direkt i stället: nivåerna emellan hoppas över, och policyn fortsätter från den nivå du valde. Ett samtal och appen OneUptime On-Call larmar nästa nivå.

Vad som händer sedan beror på vilka andra som larmas:

- Andra på samma nivå larmas fortfarande: policyn väntar på dem, som förut. Den går vidare när nivåns väntetid går ut, eller så snart den sista av dem också eskalerar larmet.
- Ingen annan finns kvar på nivån: nästa nivå larmas direkt.
- Det var den sista nivån: om **Upprepningspolicy** säger att den ska upprepas börjar policyn om från **Level 1** direkt. Annars stoppar larmandet, och någon måste ta hand om det.

Att eskalera ett larm bekräftar det inte: incidenten eller larmet väntar fortfarande på att någon bekräftar, och den som eskalerade det kan fortfarande bekräfta själv. Den här körningen larmar inte hen om det igen: en senare nivå, eller en upprepning, som nämner hen hoppar över hen. När alla som den larmade har eskalerat det och ingen finns kvar att larma stoppar larmandet, och incidentens feed säger det.

Ett larm som ett arbetsflöde skickar direkt till personer har inga nivåer: eskalerar du det larmas du inte mer, och när alla som det larmade har eskalerat det stoppar larmandet.

Varje gång ett larm eskaleras registreras det. Körningens **Tidslinje för körningen** markerar personens rad **Eskalerad**, incidentens feed säger "Alex Kim escalated the page from on-call policy Payments at Level 1 of 3.", körningens meddelande i Slack och Microsoft Teams säger att hen eskalerade det, och hens **Jourloggar** visar larmet som **Eskalerad**. En nivå som hoppades över för en senare är markerad **Hoppade över** i **Tidslinje för körningen**, och feeden säger "On-call policy Payments skipped Platform leads (Level 2 of 3): the page was escalated past it."

## Redigera, ändra ordning på och ta bort regler

Varje regels kort har **Redigera regel** och en **⋯**-meny med de andra åtgärderna:

- **Redigera regel** öppnar samma dialog på en sida, ifylld med regeln som den är: dess mottagare, dess väntetid och dess namn och beskrivning under **Fler fält**. Lägg till eller ta bort mottagare och klicka på **Spara ändringar**. Rensar du namnet får regeln sitt nivås namn igen.
- **Flytta upp** och **Flytta ned** i en regels **⋯**-meny ändrar dess nivå. En regel som har sitt nivås namn behåller ett namn som stämmer med dess plats: när **Level 3** flyttas upp förbi **Level 2** byter de två namn. Ett namn du själv har valt, till exempel **Chefer**, förblir detsamma var regeln än hamnar.
- **Ta bort regel** frågar först och säger vem nivån larmar. Tar du bort en nivå flyttas nivåerna under den upp, och regler som har sitt nivås namn byter namn så att de stämmer.

## Skapa regler med API:et eller Terraform

Eskaleringsregler är resursen `/api/on-call-duty-policy-escalation-rule`; de personer, team och jourscheman som en regel larmar är resurserna `/api/on-call-duty-policy-escalation-rule-user`, `-team` och `-schedule`.

- En regel som skapas utan `name` får sitt nivås namn, som i instrumentpanelen: **Level 3** för en regel som blir den tredje nivån i sin policy. Terraforms resurs för eskaleringsregler kräver fortfarande ett namn.
- `escalateAfterInMinutes` har inget standardvärde utanför instrumentpanelen. En regel som skapas utan det väntar inte: nästa nivå larmas så snart den här har körts. Ange det uttryckligen — 30 är det som instrumentpanelen föreslår.
- En regel som skapas med `onCallSchedules`, `teams` eller `users` (listor med id:n) i sina `miscDataProps` får de mottagarna; det är så instrumentpanelens väljare **Avisera** skickar dem. En regel som skapas utan dem larmar ingen förrän du lägger till mottagare via resurserna ovan.
- En regel som skapas med `nextInRotationSchedules` (en lista med schema-id:n) i sina `miscDataProps` larmar nästa person i rotationen för vart och ett av de schemana. På resursen `-schedule` gör en rad med `pageNextInRotation` satt till `true` samma sak; värdet sätts när raden skapas.
- En regel larmar varje person, varje team och varje jourschema en gång, och ett jourschema en gång för varje sätt den larmar det på. Att lägga till en mottagare som regeln redan larmar, via resurserna ovan eller Terraform, nekas med ett fel som nämner mottagaren och regeln, och ingenting ändras. Ett id som står två gånger i en lista i `miscDataProps` läggs till en gång.
- Regler som har sitt nivås namn byter namn när du flyttar eller tar bort regler i instrumentpanelen. Att ändra `order` via API:et eller Terraform ändrar bara ordningen.
- Att skapa en jourpolicy på `/api/on-call-duty-policy` med `onCallSchedules`, `teams` eller `users` (listor med id:n) i dess `miscDataProps` ger den dess första eskaleringsregel, som instrumentpanelen gör: **Level 1**, som larmar dem, med en `escalateAfterInMinutes` på 30. Varje id måste höra till projektet och anroparen måste få skapa eskaleringsregler, annars skapas inte policyn. En policy som skapas utan dem har inga regler, som tidigare; Terraforms resurs för policyer skickar dem inte.

```bash
curl -X POST https://oneuptime.com/api/on-call-duty-policy \
  -H "apikey: $ONEUPTIME_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{
    "data": {
      "projectId": "<project-id>",
      "name": "Production on-call"
    },
    "miscDataProps": {
      "onCallSchedules": ["<schedule-id>"],
      "users": ["<user-id>"]
    }
  }'
```

## Nästa steg

:::cards
- [Jourscheman](/docs/on-call/schedules): Bygg de rotationer som en nivå larmar.
- [Tidslinje för jourscheman](/docs/on-call/schedule-timeline): Se vem som har jour i alla scheman och hitta täckningsluckor.
- [Policy för inkommande samtal](/docs/on-call/incoming-call-policy): Låt uppringare nå jourhavande tekniker via telefon.
:::
