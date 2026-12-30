# Statussidans resurser och grupper

En resurs är en rad på din statussida: en monitor eller en monitorgrupp, med ett namn som dina kunder förstår, dess aktuella status och, om du vill, dess upptid och historik. Grupper är sektioner som innehåller resurser, så att en sida med fyrtio monitorer läses som "API", "Webbapp" och "Datapipeline" i stället för som en ändlös lista. Du bygger båda på en och samma skärm: öppna en statussida och välj **Resurser** i dess sidomeny.

> [!TIP]
> Ny här? Följ guiden först: [Publicera en statussida](/docs/guides/status-page).

:::cards
- [Lägg till en monitor](#lägg-till-en-monitor): Lägg en monitor på sidan, med namnet som besökarna läser.
- [Grupper](#grupper): Dela upp sidan i sektioner och nästla dem.
- [Monitorregler](#lägg-till-monitorer-automatiskt-med-monitorregler): Låt en regel lägga till alla matchande monitorer åt dig.
- [Monitorgruppsregler](#lägg-till-monitorgrupper-automatiskt-med-monitorgruppsregler): Låt en regel lägga till alla matchande monitorgrupper åt dig.
- [Importera grupper från CSV](#importera-grupper-från-csv): Bygg en djup hierarki på en gång.
:::

Besökare avgör utifrån de här raderna om "det är jag eller de", så ge dem de namn som kunderna använder om din produkt: **Checkout API**, inte `prod-checkout-lb-healthcheck-us-east-1`.

## Hur en status rör sig uppåt på sidan

Varje rad visar den aktuella statusen för sin monitor. Varje nivå ovanför visar den sämsta statusen av allt under den, där den sämsta statusen är den med högst prioritet bland ditt projekts monitorstatusar.

```mermaid title="Hur en monitors status når toppen av sidan"
flowchart TB
    subgraph Rows["Resursrader"]
        direction LR
        M["Monitor:<br/>sin egen status"]
        MG["Monitorgrupp:<br/>den sämsta av dess monitorer"]
    end
    Rows --> G["Grupprubrik:<br/>sämsta status under den"]
    G --> P["Överordnad grupp:<br/>sämsta status under den"]
    Rows --> O["Banner med övergripande status:<br/>sämsta status på sidan"]
```

En resurs avgör mer än färgen på sin rad:

- **Arkiverade monitorer visas inte.** En arkiverad monitor kontrolleras inte längre, så dess senaste status är fryst; sidan utelämnar dess rad (och utelämnar den från en monitorgrupps status) i stället för att visa den frysta statusen som om den vore aktuell. Raden behålls, så när monitorn tas ur arkivet kommer den direkt tillbaka.
- **En monitor med avstängd övervakning visas som Inte övervakad.** Ingenting kontrollerar den, så den status den senast hade säger ingenting nu: dess rad visar **Inte övervakad** i grått och räknas varken in i gruppen ovanför den eller i bannern med den samlade statusen. Dess historikstaplar behåller dess historik fram till att övervakningen stängdes av och utelämnar tiden därefter: en dag då den var avstängd visar **Inte övervakad** i stället för inga data, och en dag då den var avstängd en del av tiden säger hur länge. En monitorgrupp räknar bara sina monitorer med påslagen övervakning, och visar **Inte övervakad** när den är avstängd för alla; dess staplar och drifttid utelämnar för varje monitor tiden med avstängd övervakning, och en dag då den var avstängd för alla visar också **Inte övervakad**. När ingenting på sidan övervakas säger bannern det. Staplarna och drifttiden utesluter på samma sätt tiden då en incident som deklarerats för hand eller en underhållshändelse pausade en monitor utan att sätta den i en status: dess status var bara det som dess senaste kontroll såg, och en dag som en sådan paus uteslöt visar **Pausad av en incident** eller **Pausad för schemalagt underhåll** i stället för **Inte övervakad**. En paus från en incident eller en händelse som satte monitorn i en status räknas som den statusen. Se [Övervakning medan en incident är öppen](/docs/incidents/declaring-incidents#övervakning-medan-en-incident-är-öppen) och [Vad en händelse påverkar](/docs/scheduled-maintenance/index#vad-en-händelse-påverkar).
- **En monitor som ingenting har kontrollerat än visas som Inte övervakad än.** Varje monitor börjar med en status som säger att den är i drift, så tills dess första kontroll kommer tillbaka visar dess rad **Inte övervakad än** i grått i stället för den statusen, och räknas varken in i gruppen ovanför den eller i bannern med den samlade statusen. En monitorgrupp håller sina monitorer som ingenting har kontrollerat än utanför sin status, och visar **Inte övervakad än** när ingen av dem har kontrollerats. Dess historikstaplar och drifttid börjar också vid den första kontrollen: en dag före den visar inga data, inte en dag i drift, och en resurs som ingenting har kontrollerat än visar ett tankstreck som drifttid och räknas inte in i drifttiden för gruppen ovanför den eller i den samlade drifttidsprocenten. En status som en incident eller en person satte före den första kontrollen visas och räknas in i drifttiden som den är. När ingenting på sidan har kontrollerats än säger bannern det.
- **Resurser avgör vilka incidenter sidan visar.** En incident visas här, och sidans prenumeranter får höra om den, när en av incidentens monitorer är en resurs på sidan, direkt eller via en monitorgrupp. Lägg samma monitor på flera sidor så når dess incidenter alla, om inte en incident är begränsad till några av de sidorna. Se [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience).
- **En monitorgrupps rad står för varje monitor i den, även för prenumeranter.** På en sida som låter prenumeranter välja resurser får den som prenumererar på en monitorgrupp höra om incidenter, underhållshändelser och meddelanden för alla monitorer i gruppen, som om personen hade valt den monitorn. Se [Prenumeranter och meddelanden](/docs/status-pages/subscribers#låta-prenumeranter-välja-resurser-och-händelsetyper).

## Skärmen Resurser

Objektet heter **Resurser** i projekt där monitorgrupper är aktiverade, och **Monitorer** i de övriga; det är samma skärm. Grupper hade tidigare en egen sida, och den gamla adressen `/groups` öppnar nu den här skärmen.

Skärmen är delad i två:

| Del | Vad den innehåller |
| ---- | ------------- |
| **Gruppnavigator** (till vänster) | Alla sidans grupper som ett träd, med rutan **Sök grupper...** ovanför och en räkning nedanför, som `3 groups · 12 resources`. En lång lista slutar med knappen **Show N more of M**. |
| **Överst på sidan** | Navigatorns första rad: resurser utan grupp, som besökare ser först, ovanför alla grupper. På en sida utan grupper heter den högra panelen i stället **Alla resurser**. |
| **Resurspanel** (till höger) | Den valda gruppens resurser. Dess rubrik innehåller **Redigera grupp**, huvudknappen **Lägg till monitor** och menyn **Fler åtgärder**. |
| Kortets rubrik | **Ny grupp** och en meny med tre punkter med **Importera grupper från CSV** och **Uppdatera**. |

**Tomma lägen berättar vad du ska göra.** En tom grupp visar **Inga monitorer här än** med **Lägg till monitor**, **Lägg till flera** och, bara så länge sidan inte har några grupper alls, **Skapa en grupp**. En sökning utan träffar visar **Inga resurser matchar din sökning**.

## Lägg till en monitor

:::steps
### Välj var raden ska stå

Välj i gruppnavigatorn den grupp som resursen hör till, eller **Överst på sidan** för en rad utan grupp.

### Klicka på Lägg till monitor

Dialogrutan **Add a monitor to {group}** öppnas. Den består av en sida.

### Välj monitorn

Välj den i **Monitor** (platshållare **Välj övervakning**). **Visningsnamn**, texten som besökarna läser, fylls i med monitorns namn och följer med när du väljer en annan monitor, tills du skriver ett eget namn. Det lagras separat från monitorns eget namn, så att byta namn här ändrar ingenting i övervakningen.

### Ange visningsalternativen, om du vill

**Fler fält** är hopfällt. Det innehåller **Beskrivning** (valfri markdown som visas under raden, bra för en mening som förklarar vad tjänsten faktiskt gör; en bild i den visas för alla besökare) och [visningsalternativen](#visningsalternativ-för-en-resurs). Låt det vara stängt så får resursen deras standardvärden.

### Spara resursen

Klicka på **Lägg till monitor**. Raden visas i gruppen och på statussidan.
:::

I en rutnätsgrupp ber dialogrutan också om raden och kolumnen som monitorn ska stå i, ovanför **Fler fält**; se [Listlayout eller rutnätslayout](#listlayout-eller-rutnätslayout).

> [!TIP]
> För att visa flera kontroller som en rad lägger du till en [monitorgrupp](/docs/monitor/monitor-groups). Med reglaget **Monitorgrupper** aktiverat (**Projektinställningar** > **Grundläggande** > **Produkter**, som sparas så snart du slår om det) står det en länk under listrutan: **Lägg till en monitorgrupp i stället.** Klicka på den så blir **Monitor** till **Monitorgrupp** (**Välj monitorgrupp**); **Lägg till en monitor i stället.** växlar tillbaka.

**Redigera resurs**, pennan på en rad, öppnas på det raden visar: en monitorgrupps rad på **Monitorgrupp**, med gruppen vald, och en monitors rad på **Monitor**. Med reglaget **Monitorgrupper** aktiverat lyder länken under listrutan **Visa en monitor i stället.** på en grupps rad och **Visa en monitorgrupp i stället.** på en monitors. Den byter listrutan bara i den dialogrutan, och när du sparar visar raden det du valde i stället. **Visningsnamn** följer det nya valet så länge det fortfarande är namnet på det raden visade, och förblir som det är när du har bytt namn på raden. I listan säger en grupps rad, vars visningsnamn är gruppens eget, **Samma som monitorgruppens namn**.

### Lägg till flera på en gång

**Lägg till flera** (även **Lägg till flera monitorer** i menyn **Fler åtgärder**) öppnar **Lägg till flera monitorer**. Den är också en sida: en flervalslista **Monitorer**, sedan samma hopfällda **Fler fält**, vars visningsalternativ gäller för varje monitor som du väljer. Varje resurs får sitt visningsnamn och sin beskrivning från sin monitor, och **Lägg till monitorer** lägger till alla. Det är det snabbaste sättet att fylla en ny sida.

Flervalslistan har fliken **Etiketter**: klicka på en etikett så väljs alla monitorer med den på en gång.

Monitorgrupper läggs till på samma sätt. När reglaget **Monitorgrupper** är på har **Fler åtgärder** också **Lägg till flera monitorgrupper**, som öppnar **Lägg till flera monitorgrupper**: en flervalslista **Monitorgrupper**, sedan samma hopfällda **Fler fält**. Varje resurs får sitt visningsnamn och sin beskrivning från sin monitorgrupp, och **Lägg till monitorgrupper** lägger till alla; en monitorgrupp som redan finns på sidan lämnas som den är och listas under **Redan tillagda**. Länken under flervalslistan, **Lägg till monitorgrupper i stället.** eller **Lägg till monitorer i stället.**, växlar mellan de två dialogerna och behåller de visningsalternativ du har valt. I en tom grupp öppnar **Lägg till flera** med monitorgrupper när **Lägg till monitor** har växlats till dem.

### Det är säkert att lägga till efter etikett två gånger

En statussida visar en monitor en gång. Att lägga till är idempotent, så när du väljer samma etikett igen efter att ha gett några nya monitorer den läggs bara de nya till: monitorerna som redan finns på sidan förblir exakt som de är, med det visningsnamn och de alternativ som du gav dem.

Sammanfattningen efter tillägget av flera säger samma sak: tillagda monitorer listas under **Tillagd**, och de som redan fanns där under **Redan tillagda**. Ingenting rapporteras som ett fel, och ingenting skrivs för dem.

Samma regel gäller överallt där en resurs skapas. Att lägga till en monitor som redan finns på sidan från formuläret för en monitor, eller att låta en befintlig resurs peka på den från redigeringsformuläret, avvisas med *"This monitor is already added to this status page"*, även när den befintliga resursen står i en annan grupp, eftersom en besökare ändå skulle se monitorn två gånger. För att visa en monitor i en annan grupp tar du bort den resurs som den redan har och lägger till den där du vill ha den.

En resurs visar en monitor eller en monitorgrupp, aldrig båda och aldrig ingen av dem. Att rikta en resurs mot den ena tömmer den andra, så att flytta en rad från en monitor till en monitorgrupp är en enda ändring. Genom API:t avvisas en resurs som nämner båda med *"A status page resource shows a monitor or a monitor group, not both. Send one of them."*, och en som inte nämner någon av dem, eller en ändring som skulle lämna den utan någon av dem, med *"A status page resource needs a monitor or a monitor group to show"*.

## Visningsalternativ för en resurs

Sektionen **Fler fält** är densamma i formuläret för en monitor och i dialogrutan för flera. Den börjar hopfälld i båda, och även i **Redigera resurs**, där dess hopfällda rubrik visar vad i den som inte står på standardvärdet. Allt här gäller per resurs: två rader i samma grupp kan vara olika inställda.

| Fält | Standard | Vad det gör |
| ----- | ------- | ------------ |
| **Verktygstips** (`displayTooltip`) | Tomt | Visas som verktygstips bredvid resursen på din statussida. Använd det för omfattningen: "Kunder i USA och EU". |
| **Visa aktuell resursstatus** (`showCurrentStatus`) | På | Visar den aktuella statusen, som i drift, försämrad eller offline, bredvid raden. |
| **Visa upptid %** (`showUptimePercent`) | Av | Visar en upptidsprocent bredvid resursen. |
| **Välj precision för drifttid** (`uptimePercentPrecision`) | En decimal | Visas när **Visa upptid %** är aktiverat, och är då obligatoriskt. |
| **Visa statushistorikdiagram** (`showStatusHistoryChart`) | På | Visar resursens dagliga staplar med upptidshistorik. |

**Visningsnamn** (`displayName`) och **Beskrivning** (`displayDescription`) är också bara för visning: de ändrar aldrig själva monitorn.

## Upptidsprocent och historikdiagram

**Visa upptid %** och **Visa statushistorikdiagram** läser båda en enda inställning för hela sidan: hur många dagar de täcker. Det är **Upptidshistorik** på kortet **Vad din statussida visar** under **Statussidor → din sida → Avancerad → Inställningar**. Den accepterar 1 till 90 dagar och är 90 som standard. Aktivera alltså reglagen per resurs och ange fönstret en gång för hela sidan.

**Precision är en bedömningsfråga.** **Välj precision för drifttid** erbjuder `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` och `99.999% (Three Decimal)`. Fler decimaler ser exakta ut och bjuder in till diskussioner om den tredje; publicerar du ett SLA på tre nior, matcha det och inte mer.

Grupper har sina egna varianter av de här reglagen (se nedan), så en grupp kan visa en sammanlagd procent medan monitorerna i den håller tyst, eller tvärtom.

Färgerna på historikdiagrammets staplar anges under **Fler inställningar** på sidan **Utseende**, och vilka monitorstatusar som räknas som "nere" under **Räknas som driftstopp**, på kortet **Vad din statussida visar** under **Inställningar**; båda beskrivs i [Statussidans varumärke och domäner](/docs/status-pages/branding-and-domains).

Varje stapel är en dag. Peka på en stapel eller klicka på den (tryck på den på en telefon, eller tryck Enter med tangentbordet) för att läsa dagen: dess upptid, hur länge varje status varade, incidenterna som deklarerades den dagen och det schemalagda underhållet som pågick under den, var och en med en länk till sin egen sida. På en sida som visar episoder men inte incidenter listar dagen i stället de episoder som dess incidenter hör till, varje episod en gång, med en länk till episodens sida. En dag med schemalagt underhåll har ett blått band överst på sin stapel, och medan en händelse pågår står det "Under underhåll" bredvid namnet på varje resurs för dess monitorer. Underhåll ändrar varken en stapels färg eller upptiden, som kommer från monitorns statusar. En händelse med en **Ändra övervakningsstatus till** räknar sin tid som den statusen: för att räkna planerat arbete som uppe ger du den en status som inte är en av sidans statusar under **Räknas som driftstopp**. En händelse utan en utesluter sin tid ur staplarna och upptiden, som tid med avstängd övervakning utesluts: ingenting kontrollerade monitorn, så den status den lämnades i säger ingenting om arbetet. En dag som den tiden fyller visar **Pausad för schemalagt underhåll** i stället för **Inte övervakad**. Se [Vad en händelse påverkar](/docs/scheduled-maintenance/index#vad-en-händelse-påverkar).

Varje stapel är en dag i läsarens egen tidszon, samma som sidan visar alla andra tider i, så den sista stapeln är läsarens i dag. En monitorgrupps stapel visar hur länge gruppen själv var i varje status den dagen: i varje ögonblick har gruppen den sämsta statusen bland sina monitorer, så en dags statusar summeras till den tid då minst en av dess monitorer kontrollerades, och aldrig till mer än dagen.

**Servicetid.** Upptiden mäts dygnet runt om du inte ger sidan en servicetid, till exempel måndag till lördag från 08:00 till 20:00, under **Fler inställningar** → **Servicetid** på samma sida **Inställningar**. Varje procentsats och varje stapel gäller då bara den tiden, och en rad ovanför resurserna säger till besökarna vilken tid det är. Varje stapel är en dag i servicetidens tidszon, densamma för alla besökare. En dag utan servicetid, till exempel en stängd söndag eller en helgdag, har en grå stapel med texten **Utanför servicetiden**: varken uppe eller nere, och dess incidenter listas fortfarande. Kontroller, incidenter, larm och aviseringar till prenumeranter fortsätter dygnet runt. SLO:er har en egen [servicetid](/docs/slo/introduction#servicetid).

## Grupper

De flesta grupper behöver bara ett namn.

:::steps
### Klicka på New Group

**Skapa ny grupp på statussidan** öppnas: två fält och sedan två hopfällda sektioner.

### Namnge gruppen

Skriv **Gruppnamn**: den sektionsrubrik som besökarna ser.

### Nästla den, om den hör hemma i en annan grupp

Välj en **Överordnad grupp**, eller låt den stå på **Ingen överordnad grupp (översta nivån)**. **Lägg till en undergrupp** i en grupps menyer fyller i det här åt dig.

### Skapa gruppen

Klicka på **Skapa grupp på statussidan**. Gruppen visas i navigatorn, redo för monitorer.
:::

De två fälten är **Gruppnamn** (`name`) och **Överordnad grupp** (`parentStatusPageGroupId`). De två hopfällda sektionerna innehåller resten:

- **Layout**: dess hopfällda rubrik säger **Lista** eller **Rutnät**. Den innehåller **Visningsläge** och ett rutnäts axlar (se [Listlayout eller rutnätslayout](#listlayout-eller-rutnätslayout)), och den öppnas av sig själv på en rutnätsgrupp.
- **Fler fält**: gruppnivåns varianter av resursalternativen:
  - **Gruppbeskrivning** (`description`): valfri markdown, visas under rubriken. En bild i den visas för alla besökare.
  - **Expandera på statussidan som standard** (`isExpandedByDefault`): på som standard; avgör om sektionen börjar öppen eller hopfälld för besökare.
  - **Visa aktuell gruppstatus** (`showCurrentStatus`): på som standard. Visar en status bredvid grupprubriken.
  - **Statusaggregering** (`statusAggregation`): **Sämsta status** som standard; avgör hur gruppen sammanställer statusen för sina resurser (**Sämsta status**, **Partiellt avbrott**, **Offline-tröskel** eller **Bästa status**), med **Offline Threshold (%)** (`offlineThresholdPercent`) när **Offline-tröskel** väljs.
  - **Visa upptid %** (`showUptimePercent`): av som standard, med **Välj precision för drifttid** när det är aktiverat.

För att ändra en grupp använder du **Redigera grupp** i panelens rubrik, eller **Edit group** i navigatorns radmeny: **Redigera grupp på statussidan** öppnas, med knappen **Spara ändringar**. Panelens rubrik visar märken för de inställningar som är på (**Rutnät**, **Hopfälld som standard**, **Drifttid %**), så att du ser hur en grupp är inställd utan att öppna formuläret.

### Hantera en grupp

| Var | Åtgärder |
| ----- | ------- |
| Navigatorns radmeny | **Edit group**, **Flytta upp**, **Flytta ned**, **Visa ID**, **Delete group** |
| Panelens meny **Fler åtgärder** | **Redigera den här gruppen**, **Lägg till en undergrupp**, **Flytta upp gruppen**, **Flytta ned gruppen**, **Visa grupp-ID**, **Uppdatera**, **Ta bort den här gruppen** |

En grupp som sparats utan namn visas som **Namnlös grupp**, ett gott tecken på att du tänkte skriva något.

## Nästla grupper

Grupper kan nästlas: ange **Överordnad grupp** på undergruppen, eller använd **Add a sub group inside this group** i navigatorn. Formulärets hjälptext beskriver den form som det är byggt för (ungefär Affärsenheter › Region › Marknad), och varje nivå visar den sammanlagda statusen och upptiden för allt under den.

När en grupp har undergrupper visar resurspanelen en rad med märken **Undergrupper** som länkar direkt till varje undergrupp, så att du kan gå igenom hierarkin utan att gå tillbaka till navigatorn.

Nästling lönar sig på stora sidor: en hostingleverantör med regioner inuti produkter, eller en återförsäljare med marknader inuti affärsenheter. På en sida med tolv monitorer är en enda platt nivå vänligare.

## Listlayout eller rutnätslayout

Sektionen **Layout** i gruppformuläret anger gruppens **Visningsläge** (`viewMode`), som ändrar hur gruppen visas på statussidan.

| Om du vill… | Välj |
| --------------- | ---- |
| Visa en enkel lodrät lista över tjänster, en per rad | **Lista** (standard) |
| Visa samma tjänst i flera regioner eller hyresgäster som en matris | **Rutnät** |

Välj **Rutnät** så visas ytterligare fyra fält:

| Fält | Vad du ska ange |
| ----- | ------------- |
| **Etikett för radaxel** | Namnet på raddimensionen, platshållare `Service`. |
| **Värden för radaxel** | Raderna, tillagda en i taget med **Add Row** (platshållare `e.g. Auth`). |
| **Etikett för kolumnaxel** | Kolumndimensionen, platshållare `Region`. |
| **Värden för kolumnaxel** | Kolumnerna, tillagda med **Add Column** (platshållare `e.g. US-East`). |

Varje monitor i en rutnätsgrupp står i en cell, så **Lägg till monitor** och dialogrutan för flera ber om raden och kolumnen tillsammans med monitorn, med dina egna axeletiketter.

> [!IMPORTANT]
> Ställ in axlarna innan du lägger till monitorer. En rutnätsgrupp utan rader eller kolumner visar ett meddelande om att det ännu inte finns någonstans att lägga en monitor, med knappen **Ställ in rutnätet** som öppnar gruppens formulär på sektionen **Layout**, och gruppens knapp **Lägg till monitor** är borta tills du har gjort det.

## Ordningen på det som besökarna ser

Ordningen bestämmer du själv, inte alfabetet:

| Vad | Så ändrar du ordningen |
| ---- | ----------------- |
| Resurser i en grupp | Dra en rad. Panelen säger det: **Dra en rad för att ändra ordningen som besökare ser**. |
| Grupper i förhållande till varandra | **Flytta upp** / **Flytta ned** i navigatorns radmeny, eller **Flytta upp gruppen** / **Flytta ned gruppen** i **Fler åtgärder**. |
| Resurser utan grupp | De står i **Överst på sidan** och visas alltid ovanför alla grupper, så lägg det som alla kontrollerar först där. |

**Två fall där dragning är avstängd.** En sökning i rutan **Search in {group}...** stänger av omordning (panelen säger `N of M shown · drag to reorder is off while filtering`), så rensa sökningen först. Och rutnätsgrupper ordnas aldrig om genom att dra, eftersom en monitors plats kommer från dess rad och kolumn.

Lägg den tjänst som folk frågar mest om överst. Besökare som kommer till sidan under ett avbrott slutar oftast läsa efter första skärmen.

## Lägg till monitorer automatiskt med monitorregler

En monitorregel lägger till monitorer på sidan åt dig: beskriv monitorerna en gång, så hamnar varje monitor som matchar i den grupp som du valde. Du hittar dem under **Regler → Monitorregler**, direkt under Resurser i sidans sidomeny.

:::steps
### Öppna Monitor Rules

Öppna statussidan, välj **Monitorregler** i sektionen **Regler** i dess sidomeny (klicka på sektionens rubrik om den är hopfälld) och klicka på **Skapa monitorregel**.

### Ange vilka monitorer den matchar

Under **Matcha** lägger du till minst ett villkor på **Övervakningsetiketter** (en monitor med någon av dem matchar), **Övervakningsnamn** eller **Övervakningsbeskrivning**. Med två villkor eller fler väljer du om en monitor måste uppfylla alla eller bara ett. De två mönstren accepterar ett reguljärt uttryck utan skillnad på versaler och gemener (`^api-.*`) eller ett jokertecken `*` (`*checkout*`); `.*` matchar alla monitorer.

### Välj gruppen

Under **Grupp** väljer du **Lägg till monitorer i**, eller lämnar det tomt för att lägga till monitorerna högst upp på sidan. Regelns **Namn** fylls i utifrån den, till exempel "Lägg till monitorer i Webbplats", tills du skriver ett eget namn. **Fler fält** har samma visningsalternativ som för en resurs och regelns **Beskrivning**; på en regel börjar **Visa upptid %** aktiverat.

### Spara regeln

Regeln körs direkt mot alla monitorer som redan finns, och listan visar under **Lägger till monitorer i** den grupp som den lägger till monitorer i. En ny regel är påslagen: dess reglage **Aktiverad** finns i dess redigeringsformulär.
:::

Därefter körs en regel igen för en monitor varje gång en skapas eller när dess etiketter, namn eller beskrivning ändras. En regel tar bara bort de resurser som den själv har lagt till: att stänga av den eller ta bort den tar bort dem från sidan, och en monitor som du har lagt till för hand rörs aldrig. En monitor som redan finns på sidan läggs aldrig till två gånger.

## Lägg till monitorgrupper automatiskt med monitorgruppsregler

Där ditt projekt har monitorgrupper aktiverade gör en monitorgruppsregel för monitorgrupper det som en monitorregel gör för monitorer: varje monitorgrupp som matchar läggs till som en rad i den grupp som du valde. Du hittar dem under **Regler → Monitorgruppsregler**, under Monitorregler i sidans sidomeny.

:::steps
### Öppna Monitor Group Rules

Öppna statussidan, välj **Monitorgruppsregler** i sektionen **Regler** i dess sidomeny och klicka på **Skapa monitorgruppsregel**.

### Ange vilka monitorgrupper den matchar

Under **Matcha** lägger du till minst ett villkor på **Monitorgruppsetiketter** (en monitorgrupp med någon av dem matchar) eller **Namn på monitorgrupp**. Namnet accepterar ett reguljärt uttryck utan skillnad på versaler och gemener (`^team-.*`) eller ett jokertecken `*` (`*checkout*`); `.*` matchar alla monitorgrupper.

### Välj var monitorgrupperna hamnar

Under **Grupp** väljer du **Lägg till monitorgrupper i**, eller lämnar det tomt för att lägga till monitorgrupperna högst upp på sidan. Regelns **Namn** fylls i utifrån den, till exempel "Lägg till monitorgrupper i Webbplats". **Fler fält** har samma visningsalternativ som för en monitorregel.

### Spara monitorgruppsregeln

Regeln körs direkt mot alla monitorgrupper som redan finns. Varje rad som den lägger till får namnet på sin monitorgrupp.
:::

Därefter körs en regel igen för en monitorgrupp varje gång en skapas eller när dess etiketter eller namn ändras. Precis som med monitorregler tar en regel bara bort de rader som den själv har lagt till, och en monitorgrupp som redan finns på sidan läggs aldrig till två gånger. I Terraform är regeln resursen `oneuptime_status_page_monitor_group_rule`, och en rad som den har lagt till anger den i `status_page_monitor_group_rule_id`.

## Importera grupper från CSV

Det är mödosamt att bygga en djup hierarki för hand. **Importera grupper från CSV** i kortrubrikens meny med tre punkter öppnar dialogrutan **Importera grupper från CSV**.

:::steps
### Ladda ned mallen

Klicka på **Ladda ned CSV-mall** för att hämta `status-page-groups-template.csv`.

### Fyll i den

En rad per grupp. Bara `name` är obligatoriskt; kolumnerna listas nedan.

### Ladda upp och förhandsgranska

Klicka på **Välj CSV-fil**, välj din fil och sedan **Förhandsgranska import** för att kontrollera vad som kommer att skapas innan något skrivs.

### Importera

Kör importen. Tabellen **Importresultat** listar varje rad som **Skapad**, **Misslyckades** eller **Hoppade över**, med orsaken, så att en felaktig rad aldrig försvinner i tysthet.
:::

| Kolumn | Vad den anger |
| ------ | ------------ |
| `name` | Gruppens namn. Obligatoriskt. |
| `parentName` | Namnet på den grupp som den här är nästlad i. |
| `description` | Gruppens beskrivning. |
| `isExpandedByDefault` | Om sektionen börjar öppen för besökare. |
| `showCurrentStatus` | Om en status visas bredvid grupprubriken. |
| `showUptimePercent` | Om en upptidsprocent visas bredvid gruppen. |
| `uptimePercentPrecision` | Hur många decimaler procenten använder. |
| `viewMode` | `List` eller `Grid`. |
| `rowAxisLabel` | Raddimensionens namn, för en rutnätsgrupp. |
| `rowAxisValues` | Radvärdena, för en rutnätsgrupp. |
| `columnAxisLabel` | Kolumndimensionens namn, för en rutnätsgrupp. |
| `columnAxisValues` | Kolumnvärdena, för en rutnätsgrupp. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` eller `Best Status`. |
| `offlineThresholdPercent` | Offline-procent (1 till 100), när `statusAggregation` är `Threshold`. |

Importen skapar grupper, inte resurser: lägg till monitorer efteråt med **Lägg till monitor**, **Lägg till flera** eller en monitorregel.

## Felsökning

:::details "This monitor is already added to this status page"
En sida visar varje monitor en gång, även över grupper. Monitorn har redan en resurs, kanske i en annan grupp eller tillagd av en monitorregel. Sök efter den i navigatorn, ta bort den resursen och lägg till monitorn där du vill ha den.
:::

:::details "A status page resource needs a monitor or a monitor group to show"
API:t, Terraform eller ett skript skickade en resurs utan monitor och utan monitorgrupp, eller en ändring som tömmer det den visar. Skicka `monitorId` eller `monitorGroupId`, en av de två. För att rikta en resurs mot den andra sorten skickar du den nya i samma ändring: den gamla töms. Resurser som inte visade någon av dem före den här regeln visades aldrig för besökare, och en uppgradering tar bort dem.
:::

:::details En monitor som jag lade till visas inte på statussidan
Kontrollera om monitorn är arkiverad: en arkiverad monitors rad utelämnas tills du tar den ur arkivet. Kontrollera också gruppen: en grupp som är inställd på att börja hopfälld (**Expandera på statussidan som standard** av) döljer sina rader tills en besökare öppnar den.
:::

:::details Det finns ingen knapp Lägg till monitor i en rutnätsgrupp
Rutnätet har ännu inga rader eller kolumner. Klicka på **Ställ in rutnätet**, lägg till axelvärdena i sektionen **Layout**, så kommer **Lägg till monitor** tillbaka.
:::

:::details Jag kan inte dra rader
Rensa rutan **Search in {group}...**: omordning är avstängd medan panelen är filtrerad. Rutnätsgrupper ordnas aldrig om genom att dra.
:::

## Nästa steg

:::cards
- [Statussidans varumärke och domäner](/docs/status-pages/branding-and-domains): Logotyp, favicon, historikdiagrammets färger och din egen domän.
- [Prenumeranter och meddelanden](/docs/status-pages/subscribers): Vem som får veta när de här resurserna ändras.
- [En statussida per målgrupp](/docs/status-pages/one-status-page-per-audience): Samma monitor på många sidor, och en incident som bara når några av dem.
- [Offentligt API](/docs/status-pages/public-api): Läs resurser, grupper och upptid som JSON.
:::
