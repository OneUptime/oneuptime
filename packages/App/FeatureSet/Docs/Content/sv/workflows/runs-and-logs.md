# Arbetsflödeskörningar

Varje gång ett arbetsflöde körs sparar OneUptime en redogörelse för vad som hände — när det kördes, om det lyckades och vad varje block tog emot och returnerade. Den redogörelsen kallas en **körning**. Med körningar bekräftar du att ett arbetsflöde fungerade, felsöker ett som inte gjorde det och ser tillbaka på tidigare aktivitet.

:::cards
- [Status för en körning](#status-för-en-körning): Vad Schemalagd, Väntar, Utförd och de andra statusarna betyder.
- [Läs en körning](#läs-en-körning): Följ vägen en körning tog, block för block.
- [Få veta när ett arbetsflöde misslyckas](#få-veta-när-ett-arbetsflöde-misslyckas): Dess ägare får veta det en gång, och en gång till när det fungerar igen.
- [Felsökning](#felsökning): Ett arbetsflöde som inte kördes, ett block som aldrig kördes, ett värde som kom fram tomt.
:::

## Var du hittar dem

| Sida                                                 | Vad du ser                                                                                         |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| **Arbetsflöden → Körningar**                | Varje körning av varje arbetsflöde i projektet. Filtrera på arbetsflödets namn, status och tid.    |
| **Arbetsflöde → Körningar**                 | Bara körningarna av just det här arbetsflödet. Här finns ett filter **Körnings-ID** i stället för ett arbetsflödesfilter. |
| **En enskild körning**                               | Öppnas med knappen **Visa loggar** på en körnings rad — själva raderna går inte att klicka på.     |

Startar du en körning från **Byggare** öppnas samma vy **Arbetsflödeskörning**, som redan följer körningen, så att du kan se den hända i stället för att leta efter den efteråt.

För att prova en körning igen med samma värden trycker du på Kör igen i dess vy, eller i ⋯-menyn på dess rad. En ny körning startar från utlösaren med det som den körningen startade med, så en webhooks nyttolast behöver inte skickas igen, och den kör arbetsflödet som det är nu, så du kan ändra ett steg och prova direkt. Dess steg körs på riktigt, och medan arbetsflödet är avstängt är det en testkörning. Panelen för att köra arbetsflödet i Builder erbjuder värdena från den senaste körningen på samma sätt. Ett test av ett enda steg körs igen från steget. En körning som startade med mer än 1 MB värden kan inte köras igen, och inte heller en körning från innan OneUptime sparade dessa värden. De är krypterade och ingen kan läsa dem via API:et.

## Status för en körning

```mermaid title="Statusarna en körning går igenom"
stateDiagram-v2
    state "Schemalagd" as Scheduled
    state "Körs" as Running
    state "Väntar" as Waiting
    state "Utförd" as Executed
    state "Fel" as Failed
    state "Tidsgränsen överskreds" as TimedOut
    [*] --> Scheduled: utlösaren<br/>aktiveras
    Scheduled --> Running: körmotorn<br/>plockar upp den
    Scheduled --> Failed: inte upplockad<br/>inom 5 minuter
    Running --> Waiting: ett Sleep-block
    Waiting --> Running: tiden har gått
    Running --> Executed: den nådde slutet
    Running --> Failed: ett block<br/>stoppade<br/>körningen
    Running --> TimedOut: den fick<br/>slut på tid
    Executed --> [*]
    Failed --> [*]
    TimedOut --> [*]
```

| Status                              | Vad den betyder                                                                                                                                                                                                                                                       |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Schemalagd**                      | Utlösaren aktiverades och körningen står i kö för körmotorn. Vanligtvis en bråkdel av en sekund. En körning som fortfarande är schemalagd efter 5 minuter misslyckas: inget plockade upp den.                                                                       |
| **Körs**                            | Arbetsflödet pågår.                                                                                                                                                                                                                                                   |
| **Väntar**                          | Körningen står parkerad vid ett **Paus**-block och fortsätter av sig själv. Den håller ingen worker medan den väntar.                                                                                                                                              |
| **Utförd**                        | Körningen nådde slutet utan att misslyckas. Det är det lyckade läget: etiketten säger **Utförd**, inte ”Lyckades”.                                                                                                                                                 |
| **Fel**                             | Ett block stoppade körningen, eller misslyckades utan att något var kopplat till dess utgång **Fel**. Används också när en köad körning aldrig plockas upp, när återupptagningen av en sovande körning går förlorad och när arbetsflödet stängdes av eller arkiverades medan körningen väntade vid ett **Paus**-block. |
| **Tidsgränsen överskreds**          | Körningen tog längre tid än tillåtet: 2 minuter som standard. Se [Hur länge en körning får ta](/docs/workflows/configuration#hur-länge-en-körning-får-ta).                                                                                                              |
| **Exekvering överskred aktuell plan** | Projektet har förbrukat sina arbetsflödeskörningar för de senaste 30 dagarna, eller så är abonnemanget obetalt. Körningen registreras men utförs inte, och räknas inte in bland dem. Endast OneUptime Cloud.                                                        |
| **Inte schemalagd**                 | Arbetsflödet sparades med ett schema som inte är ett giltigt cron-uttryck, eller som nämner en variabel som inte innehåller ett. Det nya schemat sattes inte: arbetsflödet behåller det schema det hade, om det hade något. Radens logg säger vad som är fel. Raden är ingen körning, så den räknas inte in bland din plans arbetsflödeskörningar. |

Ett block som tar sin utgång **Fel** — ett API-block som fick ett 4xx-svar, till exempel — får bara körningen att misslyckas när inget är kopplat till **Fel**. Är block kopplade dit körs de, och körningen kan ändå sluta som **Utförd**. Är inget kopplat körs resten av körningen vidare, sedan slutar den som **Fel**, och den sista raden i dess **Full Log** nämner blocket. Hur som helst ritas själva steget i rött, så att du hittar det.

## Läs en körning

Klicka på **Visa loggar** på en körning för att öppna den. Vyn **Arbetsflödeskörning** har två flikar, **Steg** och **Full Log**.

### Fliken Steg

Vägen körningen tog, med ett numrerat kort per block, i den ordning de kördes. Utan att du öppnar något visar varje kort:

- Blockets titel och ID, om det är markerat **Lyckades** eller **Misslyckades**, och hur lång tid det tog.
- Vilken utgång det tog, med det namn arbetsytan ger den, och vart den ledde: nästa stegs nummer och namn, eller en notering om att inget är kopplat till den, så körningen eller den grenen slutade där. Ett steg den ledde till men som aldrig kördes säger **(did not run)**. Utgången Error ritas i rött; Yes och No är bara vägen körningen gick. Håll muspekaren över utgångens namn för att se vad den betyder.
- Stegets fel, om det misslyckades, och eventuella varningar om det — till exempel en `{{…}}`-referens som löstes upp till ingenting.

Öppna ett kort för att se två block med detaljer:

| Block        | Vad det visar                                                                                                                                                                                                   |
| ------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Mottaget** | Inställningarna blocket fick, efter namn och i den ordning dess inställningslista har dem, efter att alla variabler fyllts i. En inställning som hänvisar till ett annat steg eller en variabel visar referensen bredvid värdet den blev, och **Did not resolve** när den blev ingenting. |
| **Returned** | Det det producerade, med varje värdes ID (den sista delen av en `returnValues`-referens). Listor och objekt visas med indrag.                                                                                    |

Misslyckade steg, steg med en varning och en körnings enda steg börjar öppna. Räknaren på fliken **Steg** blir röd när något misslyckades och orange när ett steg har en varning.

Några körningar läses annorlunda:

- **En testkörning.** En körning som någon startade med **Kör arbetsflöde** eller **Run just this step** medan arbetsflödet var avstängt säger **Testkörning** högst upp, med vem som startade den, och båda listorna över körningar markerar den som **Testkörning** bredvid dess status. Dess block kördes på riktigt; bara arbetsflödets utlösare var pausad. Filtrera på **Testkörning** för att bara visa testkörningarna, eller bara de andra.
- **Ett test av ett steg.** En körning som startades med **Run just this step** säger **Only this step ran** högst upp. Stegen före det kördes inte, så värden som det läser från dem saknas (räkna med en varning **Did not resolve** för dem), och stegen efter det säger **(not run in this test)**. Använd **Kör arbetsflöde** för att prova hela vägen.
- **En körning som stoppades mellan steg.** Om körningen stoppades av en orsak som inget steg förklarar — den fick slut på tid mellan två steg, eller misslyckades före sitt första steg — slutar vägen med **The run stopped here** och orsaken.
- **En sovande körning.** En körning som väntar vid ett **Paus**-block slutar med **Sleeping** och tidpunkten då den fortsätter av sig själv; stegen efter Sleep säger **(not run yet)**.

ID:t under varje stegs titel är exakt det som ska stå i en `{{local.components.<id>.returnValues.…}}`-referens, vilket gör det här till det snabbaste sättet att få en referens rätt.

Värdena som visas är det blocket tog emot, efter att variablerna fyllts i och innan blocket gjorde något med dem, med två undantag: hemligheter och fält som blocket markerar som känsliga döljs, och ett värde på mer än 4 000 tecken kapas med "… (truncated)". En körning behåller sina senaste 100 steg; en lång eller ofta återupptagen körning visar en orange notering där de tidigare släpptes. Körningar som registrerades innan utgångarnas namn sparades visar utgången med dess ID, utan vart den ledde.

Ett värde som ett block markerar som känsligt, som bilderna som **Hämta filer från Markdown** returnerar, förblir dolt i varje block efter det, även efter en **Paus**. Ett senare block som får det visar det dolt i det som det tog emot och i det som det returnerade, och dess text döljs överallt där den förekommer i det som körningen registrerar: ett meddelande som innehåller det eller ett fel som citerar det. Korta delar av det som säger vad som lämnades vidare, som en fils namn eller typ, finns kvar. Blocken själva får fortfarande det verkliga värdet.

### Fliken Full Log

Den råa loggen rad för rad som körmotorn skrev den, inklusive allt blocken loggade själva, som ett **Logg**-blocks värde eller ett skripts `console.log`. Använd den när fliken Steg inte förklarar felet.

Varje värde som loggen skriver, oavsett om det är det som ett block tog emot, det som det returnerade eller det som det loggade, kapas till sina första 65 536 tecken och slutar med hur många som utelämnades, som `… (10,420,113 more characters left out)`. Ett blocks mottagna värden och returnerade värden kapas var för sig, så att ett långt värde inte döljer de andra. Hemligheter och känsliga värden döljs innan ett värde kapas, så att ett värde som kapningen skulle dela ändå döljs helt.

## Kopiera och ladda ner en körning

Högst upp i vyn **Arbetsflödeskörning**, bredvid stängningsknappen, lägger **Kopiera logg** hela **Full Log** i urklipp, redo att klistras in i en chatt eller ett ärende. **Ladda ner** sparar körningen som en fil:

| Nedladdning                             | Det här får du                                                                                                                                                                                                                         |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Ladda ner logg**                      | En `.txt`-fil med loggen som körmotorn skrev den, under en kort rubrik: arbetsflödets namn och ID, körningens ID, dess status och när den schemalades, startade och slutfördes. Av en mycket lång logg behålls början och slutet, med en anteckning emellan om hur mycket som har utelämnats: se `WORKFLOW_MAX_LOG_CHARS` i [inställningsreferensen](/docs/self-hosted/settings-reference).                             |
| **Ladda ner körning som JSON**          | En `.json`-fil med samma uppgifter som data, stegen som fliken **Steg** visar (vad varje steg tog emot och returnerade, och vilken utgång det tog) och loggen som en lista med rader. Stegen har samma form som API:t returnerar en körnings `stepTrace` i, och precis som på fliken **Steg** är det körningens senaste 100. Loggen är densamma som **Ladda ner logg** ger. |

Samma två nedladdningar finns i menyn **⋯** för varje körning i båda listorna över körningar, så att du kan spara en körning utan att öppna den. En körning som du startade från **Byggare** kan kopieras eller laddas ner medan den fortfarande pågår; du får det den har loggat hittills.

Filerna namnges efter arbetsflödet, körningen och när den startade, i UTC, så att en mapp med dem sorteras efter arbetsflöde och sedan efter tid: `nightly-sync-run-<run id>-2026-09-30T10-00-01.txt`.

En nedladdning innehåller inget som du inte redan kunde läsa i körningen. Hemligheter och fält som ett block markerar som känsliga döljs när körningen registreras, så de är dolda i filen också, och alla som kan öppna en körning kan ladda ner den.

## Få veta när ett arbetsflöde misslyckas

När ett arbetsflöde börjar misslyckas får dess ägare ett e-postmeddelande med orsaken och en länk till dess körningar. De får veta det en gång, inte för varje körning som misslyckas, och en gång till när det fungerar igen: en körning har gått bra, och ingen har misslyckats på en timme. Ett arbetsflöde utan ägare talar om det för Projektägarna. Vill du få veta det på en annan kanal, eller inte alls, ändrar du **Arbetsflöde misslyckas** i dina [aviseringsinställningar](/docs/notifications/notification-settings).

Så länge det misslyckas visar arbetsflödet **Misslyckas** bredvid **Aktiverad** i **Arbetsflöden**, och dess egen sida säger sedan när.

En körning som någon har startat för hand, även en testkörning, talar inte om för någon att den misslyckades: den som startade den ser det.

På en egen installation kan OneUptimes egna mätvärden säga vilket arbetsflöde som misslyckades, för ett larm utanför OneUptime: se [Inställningarna](/docs/self-hosted/monitor-oneuptime#inställningarna).

## Felsökning

:::details Mitt arbetsflöde kördes inte
1. Se till att arbetsflödet är **Aktiverad**: brytaren sitter högst upp i dess **Byggare**, som säger det ovanför arbetsytan när arbetsflödet är avstängt. Nya arbetsflöden börjar inaktiverade, och medan ett arbetsflöde är avstängt startar dess utlösare det inte: bara **Kör arbetsflöde** och **Run just this step** gör det, som testkörningar. Ett webhook-anrop till det får HTTP 400 med ett meddelande om hur du slår på det.
2. För en utlösare för OneUptime-händelser bekräftar du att händelsen faktiskt inträffade: öppna posten och kontrollera dess historik. En **On Update**-utlösare med **Fält att bevaka** aktiveras bara när något av de fälten ändrades.
3. För en webhook-utlösare bekräftar du att det andra systemet skickar till rätt URL. De flesta verktyg loggar när de skickar en webhook — kontrollera där.
4. För en schemautlösare bekräftar du att cron-uttrycket stämmer med tiden du förväntar dig. Scheman körs i UTC.

Om körningen syns, med statusen **Exekvering överskred aktuell plan**, har projektet förbrukat alla sina arbetsflödeskörningar för de senaste 30 dagarna, eller så är abonnemanget obetalt. Körningens logg nämner antalet och din plans gräns. Det gäller bara OneUptime Cloud.
:::

:::details Ett senare block kördes aldrig
Ett block som inte körs är oftast ett kopplingsproblem. Öppna **Byggare** och kontrollera:

- Är det tidigare blockets utgång kopplad till det här blockets ingång?
- Tog det tidigare blocket en annan utgång än du förväntade dig — **Fel** i stället för **Framgång**, eller **Nej** i stället för **Ja**? Fliken **Steg** säger vilken utgång det tog och vart den ledde, eller att inget är kopplat till den.
:::

:::details Ett värde kom fram tomt, eller som {{…}}-text
Öppna körningen och titta på steget. En referens som inte löstes upp lyfts fram på själva steget som en varning, och dess inställning i blocket **Mottaget** är markerad **Did not resolve**.

- Ser du den bokstavliga texten `{{local.components.…}}` löstes referensen inte upp. Oftast är det ett stavfel i komponent-ID:t eller returvärdets ID — kom ihåg att det är blockets **Identifier**, inte namnet som visas på det. Kontrollera också stavningen av själva `local.components`: `{{local.componets.api-get-1.returnValues.response-body}}` skickas som bokstavlig text och körningen rapporterar ändå **Utförd**. Var körningen ett test med **Run just this step** kördes det tidigare blocket inte alls — kör hela arbetsflödet i stället.
- Ser du **Empty text**, eller ett hål i ett meddelande, kördes det tidigare blocket men har inget i det fältet. Antingen har posten inget värde där, vilket fliken **Full Log** noterar på en egen rad, eller så skickar blocket inte vidare fältet, vilket steget varnar för.

Samma varning finns på fliken **Full Log** som en rad som börjar med `Warning:`.
:::

:::details Det fungerar när jag kör det manuellt men inte från utlösaren
Öppna **Byggare**, klicka på **Kör arbetsflöde** och fyll i utlösarens fält med värden som liknar det den riktiga utlösaren skickar. Jämför sedan den körningens **Mottaget**-värden med den riktiga körningens, sida vid sida. Skillnaden ligger oftast i ett enda fälts namn eller typ.
:::

## Köra ett arbetsflöde igen

Det finns ingen knapp för att ”försöka den här körningen igen”. Gamla körningar körs aldrig om automatiskt, eftersom deras bieffekter — Slack-meddelanden, API-anrop, ärenden — kanske inte är säkra att upprepa. För att göra om arbetet rättar du arbetsflödet och låter nästa riktiga utlösare starta det, eller så öppnar du **Byggare** och klickar på **Kör arbetsflöde** med samma värden.

## Hur länge sparas körningar?

I OneUptime Cloud sparas körningar i **30 dagar** och tas sedan bort — det är därför båda listorna över körningar beskriver sig som att de täcker de senaste 30 dagarna. En självhostad installation sparar körningar i 90 dagar, eller så länge som dess administratör anger för körningsloggar i Admin Dashboard, och en körning som fortfarande är schemalagd, körs eller väntar sparas oavsett hur gammal den är. Om ett arbetsflöde körs väldigt ofta och skräpar ned din historik stänger du av det eller tar bort det.

Körningar som registrerades innan stegspårning infördes har inget innehåll i **Steg** och visar bara sin **Full Log**.

## Nästa steg

:::cards
- [Konfiguration och säkerhet](/docs/workflows/configuration): Tidsgränser, plangränser och vad som döljs i loggar.
- [Variabler](/docs/workflows/variables): Referenssyntaxen som dina block använder.
- [Komponenter](/docs/workflows/components): Vad varje block returnerar och när det tar varje utgång.
:::
