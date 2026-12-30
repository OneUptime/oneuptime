# Statusside – ressourcer og grupper

En ressource er én række på din statusside: en monitor eller en monitorgruppe, med et navn dine kunder forstår, dens aktuelle status og, hvis du vil, dens oppetid og historik. Grupper er sektioner, der indeholder ressourcer, så en side med fyrre monitorer læses som "API", "Webapp" og "Datapipeline" i stedet for én endeløs liste. Du bygger begge dele på én skærm: åbn en statusside, og vælg **Ressourcer** i dens sidemenu.

> [!TIP]
> Ny her? Følg guiden først: [Udgiv en statusside](/docs/guides/status-page).

:::cards
- [Tilføj en monitor](#tilføj-en-monitor): Sæt en monitor på siden med det navn, besøgende læser.
- [Grupper](#grupper): Del siden op i sektioner, og indlejr dem.
- [Monitorregler](#tilføj-monitorer-automatisk-med-monitorregler): Lad en regel tilføje alle matchende monitorer for dig.
- [Monitorgrupperegler](#tilføj-monitorgrupper-automatisk-med-monitorgrupperegler): Lad en regel tilføje alle matchende monitorgrupper for dig.
- [Importér grupper fra CSV](#import-af-grupper-fra-csv): Byg et dybt hierarki på én gang.
:::

Besøgende vurderer ud fra disse rækker, om "det er mig eller dem", så giv dem de navne, kunderne bruger om dit produkt: **Checkout API**, ikke `prod-checkout-lb-healthcheck-us-east-1`.

## Sådan bevæger en status sig op ad siden

Hver række viser den aktuelle status for sin monitor. Hvert niveau over den viser den værste status af alt under det, hvor den værste status er den med den højeste prioritet blandt dit projekts monitorstatusser.

```mermaid title="Sådan når en monitors status toppen af siden"
flowchart TB
    subgraph Rows["Ressourcerækker"]
        direction LR
        M["Monitor:<br/>sin egen status"]
        MG["Monitorgruppe:<br/>den værste af dens monitorer"]
    end
    Rows --> G["Gruppeoverskrift:<br/>værste status under den"]
    G --> P["Overordnet gruppe:<br/>værste status under den"]
    Rows --> O["Banner med samlet status:<br/>værste status på siden"]
```

En ressource afgør mere end farven på sin række:

- **Arkiverede monitorer vises ikke.** En arkiveret monitor tjekkes ikke længere, så dens seneste status er frosset; siden udelader dens række (og udelader den fra en monitorgruppes status) i stedet for at vise den frosne status, som om den var aktuel. Rækken bevares, så når monitoren tages ud af arkivet, kommer den straks tilbage.
- **En monitor med overvågning slået fra vises som Ikke overvåget.** Intet tjekker den, så den status, den sidst havde, siger intet nu: dens række viser **Ikke overvåget** i gråt og tæller hverken med i gruppen over den eller i banneret med den samlede status. Dens historikbjælker beholder dens historik, indtil dens overvågning blev slået fra, og udelader tiden derefter: en dag, hvor den var slået fra, viser **Ikke overvåget** i stedet for ingen data, og en dag, hvor den delvis var slået fra, siger hvor længe. En monitorgruppe tæller kun sine monitorer med overvågning slået til og viser **Ikke overvåget**, når den er slået fra for dem alle; dens bjælker og oppetid udelader for hver monitor tiden med overvågning slået fra, og en dag, hvor den var slået fra for dem alle, viser også **Ikke overvåget**. Når intet på siden overvåges, siger banneret det. Søjlerne og oppetiden udelader på samme måde den tid, hvor en hændelse, der er erklæret i hånden, eller en vedligeholdelseshændelse holdt en monitor på pause uden at sætte den i en status: dens status var kun det, dens sidste tjek så, og en dag, som sådan en pause udelod, viser **Sat på pause af en hændelse** eller **Sat på pause for planlagt vedligeholdelse** i stedet for **Ikke overvåget**. En pause fra en hændelse eller en begivenhed, der satte monitoren i en status, tæller som den status. Se [Overvågning, mens en hændelse er åben](/docs/incidents/declaring-incidents#overvågning-mens-en-hændelse-er-åben) og [Hvad en begivenhed påvirker](/docs/scheduled-maintenance/index#hvad-en-begivenhed-påvirker).
- **En monitor, som intet har tjekket endnu, vises som Ikke overvåget endnu.** Hver monitor starter med en status, der siger, at den er i drift, så indtil dens første tjek kommer tilbage, viser dens række **Ikke overvåget endnu** i gråt i stedet for den status og tæller hverken med i gruppen over den eller i banneret med den samlede status. En monitorgruppe holder sine monitorer, som intet har tjekket endnu, uden for sin status og viser **Ikke overvåget endnu**, når ingen af dem er blevet tjekket. Dens historikbjælker og oppetid starter også ved det første tjek: en dag før det viser ingen data, ikke en dag i drift, og en ressource, som intet har tjekket endnu, viser en tankestreg som sin oppetid og holdes uden for oppetiden for gruppen over den og for den samlede oppetidsprocent. En status, som en hændelse eller en person satte før det første tjek, vises og tælles med i oppetiden, som den er. Når intet på siden er blevet tjekket endnu, siger banneret det.
- **Ressourcer afgør, hvilke hændelser siden viser.** En hændelse vises her, og sidens abonnenter hører om den, når en af hændelsens monitorer er en ressource på siden, direkte eller via en monitorgruppe. Sæt den samme monitor på flere sider, og dens hændelser når dem alle, medmindre en hændelse er begrænset til nogle af de sider. Se [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience).
- **En monitorgruppes række står for alle monitorer i den, også for abonnenter.** På en side, der lader abonnenter vælge ressourcer, hører den, der abonnerer på en monitorgruppe, om hændelser, vedligeholdelseshændelser og meddelelser for enhver monitor i gruppen, som om vedkommende havde valgt den monitor. Se [Abonnenter og meddelelser](/docs/status-pages/subscribers#lad-abonnenter-vælge-ressourcer-og-hændelsestyper).

## Skærmen Ressourcer

Punktet hedder **Ressourcer** i projekter, hvor monitorgrupper er slået til, og **Monitorer** i de andre; det er den samme skærm. Grupper havde tidligere deres egen side, og den gamle adresse `/groups` åbner nu denne skærm.

Skærmen er delt i to:

| Del | Hvad den indeholder |
| ---- | ------------- |
| **Gruppenavigator** (til venstre) | Alle sidens grupper som et træ, med feltet **Søg i grupper...** over og en optælling under, såsom `3 groups · 12 resources`. En lang liste slutter med knappen **Show N more of M**. |
| **Øverst på siden** | Navigatorens første række: ressourcer uden gruppe, som besøgende ser først, over alle grupper. På en side uden grupper hedder det højre panel i stedet **Alle ressourcer**. |
| **Ressourcepanel** (til højre) | Den valgte gruppes ressourcer. Dets overskrift indeholder **Rediger gruppe**, den primære knap **Tilføj monitor** og menuen **Flere handlinger**. |
| Kortets overskrift | **Ny gruppe** og en menu med tre prikker med **Importér grupper fra CSV** og **Opdater**. |

**Tomme tilstande fortæller dig, hvad du skal gøre.** En tom gruppe viser **Ingen monitorer her endnu** med **Tilføj monitor**, **Tilføj flere** og, kun så længe siden slet ingen grupper har, **Opret en gruppe**. En søgning uden resultater viser **Ingen ressourcer matcher din søgning**.

## Tilføj en monitor

:::steps
### Vælg, hvor rækken skal stå

Vælg i gruppenavigatoren den gruppe, ressourcen hører til, eller **Øverst på siden** for en række uden gruppe.

### Klik på Tilføj monitor

Dialogen **Add a monitor to {group}** åbner. Den består af én side.

### Vælg monitoren

Vælg den i **Monitor** (pladsholder **Vælg monitor**). **Visningsnavn**, den tekst, besøgende læser, udfyldes med monitorens navn og følger med, når du vælger en anden monitor, indtil du selv skriver et navn. Det gemmes adskilt fra monitorens eget navn, så at omdøbe det her ændrer intet i overvågningen.

### Angiv visningsindstillingerne, hvis du vil

**Flere felter** er foldet sammen. Det indeholder **Beskrivelse** (valgfri markdown vist under rækken, god til en sætning, der forklarer, hvad tjenesten faktisk gør; et billede i den vises for alle besøgende) og [visningsindstillingerne](#visningsindstillinger-for-en-ressource). Lad det være lukket, og ressourcen får deres standardværdier.

### Gem ressourcen

Klik på **Tilføj monitor**. Rækken vises i gruppen og på statussiden.
:::

I en gittergruppe beder dialogen også om den række og kolonne, monitoren skal stå i, over **Flere felter**; se [Listelayout eller gitterlayout](#listelayout-eller-gitterlayout).

> [!TIP]
> For at vise flere tjek som én række tilføjer du en [monitorgruppe](/docs/monitor/monitor-groups). Med kontakten **Monitorgrupper** slået til (**Projektindstillinger** > **Grundlæggende** > **Produkter**, som gemmes, så snart du slår den om) står der et link under rullelisten: **Tilføj en monitorgruppe i stedet.** Klik på det, og **Monitor** bliver til **Monitorgruppe** (**Vælg monitorgruppe**); **Tilføj en monitor i stedet.** skifter tilbage.

**Rediger ressource**, blyanten på en række, åbner på det, rækken viser: en monitorgruppes række på **Monitorgruppe**, med gruppen valgt, og en monitors række på **Monitor**. Med kontakten **Monitorgrupper** slået til lyder linket under rullelisten **Vis en monitor i stedet.** på en gruppes række og **Vis en monitorgruppe i stedet.** på en monitors. Det skifter rullelisten i den dialog alene, og når du gemmer, viser rækken det, du valgte, i stedet. **Visningsnavn** følger det nye valg, så længe det stadig er navnet på det, rækken viste, og bliver, som det er, når du har omdøbt rækken. På listen siger en gruppes række, hvis visningsnavn er gruppens eget, **Samme som monitorgruppens navn**.

### Tilføj flere på én gang

**Tilføj flere** (også **Tilføj flere monitorer** i menuen **Flere handlinger**) åbner **Tilføj flere monitorer**. Den er også én side: en flervalgsliste **Monitorer**, derefter de samme sammenfoldede **Flere felter**, hvis visningsindstillinger gælder for hver monitor, du vælger. Hver ressource får sit visningsnavn og sin beskrivelse fra sin monitor, og **Tilføj monitorer** tilføjer dem alle. Det er den hurtigste måde at fylde en ny side på.

Flervalgslisten har fanen **Etiketter**: klik på en etiket, og alle monitorer med den vælges på én gang.

Monitorgrupper tilføjes på samme måde. Når kontakten **Monitorgrupper** er slået til, har **Flere handlinger** også **Tilføj flere monitorgrupper**, som åbner **Tilføj flere monitorgrupper**: en flervalgsliste **Monitorgrupper**, derefter de samme sammenfoldede **Flere felter**. Hver ressource får sit visningsnavn og sin beskrivelse fra sin monitorgruppe, og **Tilføj monitorgrupper** tilføjer dem alle; en monitorgruppe, der allerede er på siden, forbliver, som den er, og står under **Allerede tilføjet**. Linket under flervalgslisten, **Tilføj monitorgrupper i stedet.** eller **Tilføj monitorer i stedet.**, skifter mellem de to dialoger og beholder de visningsindstillinger, du har valgt. I en tom gruppe åbner **Tilføj flere** med monitorgrupper, når **Tilføj monitor** er skiftet til dem.

### Det er sikkert at tilføje efter etiket to gange

En statusside viser en monitor én gang. Tilføjelse er idempotent, så når du vælger den samme etiket igen efter at have givet nogle nye monitorer den, tilføjes kun de nye: de monitorer, der allerede er på siden, forbliver præcis, som de er, med det visningsnavn og de indstillinger, du gav dem.

Oversigten efter tilføjelsen af flere siger det samme: tilføjede monitorer står under **Tilføjet**, og dem, der allerede var der, under **Allerede tilføjet**. Intet rapporteres som en fejl, og intet skrives for dem.

Den samme regel gælder alle andre steder, hvor en ressource oprettes. At tilføje en monitor, der allerede er på siden, fra formularen til én monitor, eller at lade en eksisterende ressource pege på den fra redigeringsformularen, afvises med *"This monitor is already added to this status page"*, også når den eksisterende ressource står i en anden gruppe, for en besøgende ville stadig se monitoren to gange. For at vise en monitor i en anden gruppe sletter du den ressource, den allerede har, og tilføjer den, hvor du vil have den.

En ressource viser én monitor eller én monitorgruppe, aldrig begge og aldrig ingen af dem. At rette en ressource mod den ene tømmer den anden, så at flytte en række fra en monitor til en monitorgruppe er én ændring. Gennem API'et afvises en ressource, der nævner begge, med *"A status page resource shows a monitor or a monitor group, not both. Send one of them."*, og en, der ikke nævner nogen af dem, eller en ændring, der ville efterlade den uden nogen af dem, med *"A status page resource needs a monitor or a monitor group to show"*.

## Visningsindstillinger for en ressource

Sektionen **Flere felter** er den samme i formularen til én monitor og i dialogen til flere. Den starter sammenfoldet i begge og også i **Rediger ressource**, hvor dens sammenfoldede overskrift viser, hvad der ikke står på standardværdien. Alt her gælder pr. ressource: to rækker i samme gruppe kan være sat forskelligt op.

| Felt | Standard | Hvad det gør |
| ----- | ------- | ------------ |
| **Værktøjstip** (`displayTooltip`) | Tom | Vises som værktøjstip ved siden af ressourcen på din statusside. Brug det til omfanget: "Kunder i USA og EU". |
| **Vis aktuel ressourcestatus** (`showCurrentStatus`) | Til | Viser den aktuelle status, såsom i drift, forringet eller offline, ved siden af rækken. |
| **Vis oppetid %** (`showUptimePercent`) | Fra | Viser en oppetidsprocent ved siden af ressourcen. |
| **Vælg oppetidspræcision** (`uptimePercentPrecision`) | Én decimal | Vises, når **Vis oppetid %** er slået til, og er da påkrævet. |
| **Vis statushistorikdiagram** (`showStatusHistoryChart`) | Til | Viser ressourcens daglige søjler med oppetidshistorik. |

**Visningsnavn** (`displayName`) og **Beskrivelse** (`displayDescription`) er også kun til visning: de ændrer aldrig selve monitoren.

## Oppetidsprocenter og historikdiagrammer

**Vis oppetid %** og **Vis statushistorikdiagram** læser begge én indstilling for hele siden: hvor mange dage de dækker. Det er **Oppetidshistorik** på kortet **Hvad din statusside viser** under **Statussider → din side → Avanceret → Indstillinger**. Den accepterer 1 til 90 dage og er som standard 90. Slå altså kontakterne til pr. ressource, og angiv vinduet én gang for hele siden.

**Præcision er en vurderingssag.** **Vælg oppetidspræcision** tilbyder `99% (No Decimal)`, `99.9% (One Decimal)`, `99.99% (Two Decimal)` og `99.999% (Three Decimal)`. Flere decimaler ser præcise ud og indbyder til diskussioner om den tredje; offentliggør du en SLA på tre nitaller, så match den og ikke mere.

Grupper har deres egne udgaver af disse kontakter (se nedenfor), så en gruppe kan vise en samlet procent, mens monitorerne i den holder sig stille, eller omvendt.

Farverne på historikdiagrammets søjler angives under **Yderligere indstillinger** på siden **Udseende**, og hvilke monitorstatusser der tæller som "nede" under **Tæller som nedetid** på kortet **Hvad din statusside viser** under **Indstillinger**; begge dele er beskrevet i [Statusside – branding og domæner](/docs/status-pages/branding-and-domains).

Hver søjle er én dag. Peg på en søjle, eller klik på den (tryk på den på en telefon, eller tryk Enter med tastaturet), for at læse dagen: dens oppetid, hvor længe hver status varede, de hændelser, der blev erklæret den dag, og den planlagte vedligeholdelse, der kørte på den, hver med et link til sin egen side. På en side, der viser episoder, men ikke hændelser, viser dagen i stedet den episode, som hver af dens hændelser hører til, hver episode kun én gang og med et link til episodens side. En dag med planlagt vedligeholdelse har et blåt bånd øverst på sin søjle, og mens en begivenhed er i gang, står der "Under vedligeholdelse" ved navnet på hver ressource for dens monitorer. Vedligeholdelse ændrer hverken en søjles farve eller oppetiden, som kommer fra monitorens statusser. En begivenhed med en **Skift monitorstatus til** tæller sin tid som den status: for at tælle planlagt arbejde som oppe skal du give den en status, der ikke er en af sidens statusser under **Tæller som nedetid**. En begivenhed uden en udelader sin tid af søjlerne og oppetiden, ligesom tid med overvågning slået fra udelades: intet kontrollerede monitoren, så den status, den blev efterladt i, siger intet om arbejdet. En dag, som den tid fylder, viser **Sat på pause for planlagt vedligeholdelse** i stedet for **Ikke overvåget**. Se [Hvad en begivenhed påvirker](/docs/scheduled-maintenance/index#hvad-en-begivenhed-påvirker).

Hver søjle er en dag i læserens egen tidszone, den samme som siden viser alle andre tidspunkter i, så den sidste søjle er læserens i dag. En monitorgruppes søjle viser, hvor længe gruppen selv var i hver status den dag: i hvert øjeblik har gruppen den værste status blandt sine monitorer, så en dags statusser lægges sammen til den tid, hvor mindst én af dens monitorer blev tjekket, og aldrig til mere end dagen.

**Servicetid.** Oppetiden måles døgnet rundt, medmindre du giver siden en servicetid, for eksempel mandag til lørdag kl. 08:00 til 20:00, under **Yderligere indstillinger** → **Servicetid** på samme side **Indstillinger**. Hver procent og hver søjle er så kun for den tid, og en linje over ressourcerne fortæller besøgende, hvilken tid det er. Hver søjle er en dag i servicetidens tidszone, den samme for alle besøgende. En dag uden servicetid, for eksempel en lukket søndag eller en helligdag, har en grå søjle med teksten **Uden for servicetiden**: hverken oppe eller nede, og dens hændelser vises stadig. Tjek, hændelser, advarsler og meddelelser til abonnenter kører videre døgnet rundt. SLO'er har deres egen [servicetid](/docs/slo/introduction#servicetid).

## Grupper

De fleste grupper behøver kun et navn.

:::steps
### Klik på New Group

**Opret ny gruppe på statusside** åbner: to felter og derefter to sammenfoldede sektioner.

### Navngiv gruppen

Skriv **Gruppenavn**: den sektionsoverskrift, besøgende ser.

### Indlejr den, hvis den hører til i en anden gruppe

Vælg en **Overordnet gruppe**, eller lad den stå på **Ingen overordnet gruppe (øverste niveau)**. **Tilføj en undergruppe** i en gruppes menuer udfylder dette for dig.

### Opret gruppen

Klik på **Opret gruppe på statusside**. Gruppen vises i navigatoren, klar til monitorer.
:::

De to felter er **Gruppenavn** (`name`) og **Overordnet gruppe** (`parentStatusPageGroupId`). De to sammenfoldede sektioner indeholder resten:

- **Layout**: dens sammenfoldede overskrift siger **Liste** eller **Gitter**. Den indeholder **Visningstilstand** og et gitters akser (se [Listelayout eller gitterlayout](#listelayout-eller-gitterlayout)), og den åbner af sig selv på en gittergruppe.
- **Flere felter**: gruppeniveauets udgaver af ressourceindstillingerne:
  - **Gruppebeskrivelse** (`description`): valgfri markdown, vist under overskriften. Et billede i den vises for alle besøgende.
  - **Udvid på statusside som standard** (`isExpandedByDefault`): til som standard; afgør, om sektionen starter åben eller sammenfoldet for besøgende.
  - **Vis aktuel gruppestatus** (`showCurrentStatus`): til som standard. Viser en status ved siden af gruppeoverskriften.
  - **Statusaggregering** (`statusAggregation`): **Værste status** som standard; afgør, hvordan gruppen samler sine ressourcers statusser (**Værste status**, **Delvist nedbrud**, **Offline-tærskel** eller **Bedste status**), med **Offline Threshold (%)** (`offlineThresholdPercent`), når **Offline-tærskel** er valgt.
  - **Vis oppetid %** (`showUptimePercent`): fra som standard, med **Vælg oppetidspræcision**, når den er slået til.

For at ændre en gruppe bruger du **Rediger gruppe** i panelets overskrift eller **Edit group** i navigatorens rækkemenu: **Rediger gruppe på statusside** åbner med knappen **Gem ændringer**. Panelets overskrift viser mærker for de indstillinger, der er slået til (**Gitter**, **Skjult som standard**, **Oppetid %**), så du kan se, hvordan en gruppe er sat op, uden at åbne formularen.

### Administrer en gruppe

| Hvor | Handlinger |
| ----- | ------- |
| Navigatorens rækkemenu | **Edit group**, **Flyt op**, **Flyt ned**, **Vis ID**, **Delete group** |
| Panelets menu **Flere handlinger** | **Rediger denne gruppe**, **Tilføj en undergruppe**, **Flyt gruppen op**, **Flyt gruppen ned**, **Vis gruppe-ID**, **Opdater**, **Slet denne gruppe** |

En gruppe, der er gemt uden navn, vises som **Gruppe uden titel**, et godt tegn på, at du ville skrive noget.

## Indlejring af grupper

Grupper kan indlejres: angiv **Overordnet gruppe** på undergruppen, eller brug **Add a sub group inside this group** i navigatoren. Formularens hjælpetekst beskriver den form, den er bygget til (noget i retning af Forretningsenheder › Region › Marked), og hvert niveau viser den samlede status og oppetid for alt under det.

Når en gruppe har undergrupper, viser ressourcepanelet en række mærker **Undergrupper**, der linker direkte til hver undergruppe, så du kan gå gennem hierarkiet uden at vende tilbage til navigatoren.

Indlejring betaler sig på store sider: en hostingudbyder med regioner inde i produkter eller en detailhandel med markeder inde i forretningsenheder. På en side med tolv monitorer er ét fladt niveau venligere.

## Listelayout eller gitterlayout

Sektionen **Layout** i gruppeformularen angiver gruppens **Visningstilstand** (`viewMode`), som ændrer, hvordan gruppen vises på statussiden.

| Hvis du vil… | Vælg |
| --------------- | ---- |
| Vise en enkel lodret liste over tjenester, én pr. række | **Liste** (standard) |
| Vise den samme tjeneste i flere regioner eller lejere som en matrix | **Gitter** |

Vælg **Gitter**, og der vises fire felter mere:

| Felt | Hvad du skal angive |
| ----- | ------------- |
| **Etiket for rækkeakse** | Navnet på rækkedimensionen, pladsholder `Service`. |
| **Værdier for rækkeakse** | Rækkerne, tilføjet én ad gangen med **Add Row** (pladsholder `e.g. Auth`). |
| **Etiket for kolonneakse** | Kolonnedimensionen, pladsholder `Region`. |
| **Værdier for kolonneakse** | Kolonnerne, tilføjet med **Add Column** (pladsholder `e.g. US-East`). |

Hver monitor i en gittergruppe står i en celle, så **Tilføj monitor** og dialogen til flere beder om rækken og kolonnen sammen med monitoren og bruger dine egne aksenavne.

> [!IMPORTANT]
> Opsæt akserne, før du tilføjer monitorer. En gittergruppe uden rækker eller kolonner viser en besked om, at der endnu ikke er noget sted at sætte en monitor, med knappen **Opsæt gitteret**, der åbner gruppens formular på sektionen **Layout**, og gruppens knap **Tilføj monitor** er væk, indtil du har gjort det.

## Rækkefølgen af det, besøgende ser

Rækkefølgen bestemmer du selv, ikke alfabetet:

| Hvad | Sådan ændrer du rækkefølgen |
| ---- | ----------------- |
| Ressourcer i en gruppe | Træk en række. Panelet siger det: **Træk en række for at ændre den rækkefølge, besøgende ser**. |
| Grupper i forhold til hinanden | **Flyt op** / **Flyt ned** i navigatorens rækkemenu eller **Flyt gruppen op** / **Flyt gruppen ned** i **Flere handlinger**. |
| Ressourcer uden gruppe | De står i **Øverst på siden** og vises altid over alle grupper, så sæt det, som alle tjekker først, dér. |

**To tilfælde, hvor træk er slået fra.** En søgning i feltet **Search in {group}...** slår omrokering fra (panelet siger `N of M shown · drag to reorder is off while filtering`), så ryd søgningen først. Og gittergrupper omrokeres aldrig ved at trække, fordi en monitors plads kommer fra dens række og kolonne.

Sæt den tjeneste, der oftest bliver spurgt om, øverst. Besøgende, der kommer til siden under et nedbrud, holder som regel op med at læse efter første skærmbillede.

## Tilføj monitorer automatisk med monitorregler

En monitorregel tilføjer monitorer til siden for dig: beskriv monitorerne én gang, og hver monitor, der matcher, havner i den gruppe, du har valgt. Du finder dem under **Regler → Monitorregler**, lige under Ressourcer i sidens sidemenu.

:::steps
### Åbn Monitor Rules

Åbn statussiden, vælg **Monitorregler** i sektionen **Regler** i dens sidemenu (klik på sektionens titel, hvis den er foldet sammen), og klik på **Opret monitorregel**.

### Angiv, hvilke monitorer den matcher

Under **Match** tilføjer du mindst én betingelse på **Monitoretiketter** (en monitor med en hvilken som helst af dem matcher), **Monitornavn** eller **Monitorbeskrivelse**. Med to betingelser eller flere vælger du, om en monitor skal opfylde dem alle eller kun én. De to mønstre accepterer et regulært udtryk uden forskel på store og små bogstaver (`^api-.*`) eller et jokertegn `*` (`*checkout*`); `.*` matcher alle monitorer.

### Vælg gruppen

Under **Gruppe** vælger du **Tilføj monitorer til**, eller du lader den stå tom for at tilføje monitorerne øverst på siden. Reglens **Navn** udfyldes ud fra den, f.eks. "Tilføj monitorer til Websted", indtil du skriver dit eget navn. **Flere felter** rummer de samme visningsindstillinger som for en ressource og reglens **Beskrivelse**; på en regel starter **Vis oppetid %** slået til.

### Gem reglen

Reglen kører med det samme mod alle monitorer, der allerede findes, og listen viser under **Tilføjer monitorer til** den gruppe, den tilføjer monitorer til. En ny regel er slået til: dens kontakt **Aktiveret** findes i dens redigeringsformular.
:::

Derefter kører en regel igen for en monitor, hver gang en oprettes, eller når dens etiketter, navn eller beskrivelse ændres. En regel fjerner kun de ressourcer, den selv har tilføjet: at slå den fra eller slette den fjerner dem fra siden, og en monitor, du har tilføjet i hånden, røres aldrig. En monitor, der allerede er på siden, tilføjes aldrig to gange.

## Tilføj monitorgrupper automatisk med monitorgrupperegler

Hvor dit projekt har monitorgrupper slået til, gør en monitorgrupperegel for monitorgrupper det, som en monitorregel gør for monitorer: hver monitorgruppe, der matcher, tilføjes som én række til den gruppe, du har valgt. Du finder dem under **Regler → Monitorgrupperegler**, under Monitorregler i sidens sidemenu.

:::steps
### Åbn Monitor Group Rules

Åbn statussiden, vælg **Monitorgrupperegler** i sektionen **Regler** i dens sidemenu, og klik på **Opret monitorgrupperegel**.

### Angiv, hvilke monitorgrupper den matcher

Under **Match** tilføjer du mindst én betingelse på **Monitorgruppeetiketter** (en monitorgruppe med en hvilken som helst af dem matcher) eller **Navn på monitorgruppe**. Navnet accepterer et regulært udtryk uden forskel på store og små bogstaver (`^team-.*`) eller et jokertegn `*` (`*checkout*`); `.*` matcher alle monitorgrupper.

### Vælg, hvor monitorgrupperne skal hen

Under **Gruppe** vælger du **Tilføj monitorgrupper til**, eller du lader den stå tom for at tilføje monitorgrupperne øverst på siden. Reglens **Navn** udfyldes ud fra den, f.eks. "Tilføj monitorgrupper til Websted". **Flere felter** rummer de samme visningsindstillinger som for en monitorregel.

### Gem monitorgruppereglen

Reglen kører med det samme mod alle monitorgrupper, der allerede findes. Hver række, den tilføjer, er navngivet efter sin monitorgruppe.
:::

Derefter kører en regel igen for en monitorgruppe, hver gang en oprettes, eller når dens etiketter eller navn ændres. Ligesom med monitorregler fjerner en regel kun de rækker, den selv har tilføjet, og en monitorgruppe, der allerede er på siden, tilføjes aldrig to gange. I Terraform er reglen ressourcen `oneuptime_status_page_monitor_group_rule`, og en række, den har tilføjet, angiver den i `status_page_monitor_group_rule_id`.

## Import af grupper fra CSV

Det er besværligt at bygge et dybt hierarki i hånden. **Importér grupper fra CSV** i kortoverskriftens menu med tre prikker åbner dialogen **Importér grupper fra CSV**.

:::steps
### Download skabelonen

Klik på **Hent CSV-skabelon** for at hente `status-page-groups-template.csv`.

### Udfyld den

Én række pr. gruppe. Kun `name` er påkrævet; kolonnerne er vist nedenfor.

### Upload, og se forhåndsvisningen

Klik på **Vælg CSV-fil**, vælg din fil, og derefter **Vis importen** for at tjekke, hvad der bliver oprettet, før noget skrives.

### Importér

Kør importen. Tabellen **Importresultater** viser hver række som **Oprettet**, **Mislykkedes** eller **Sprunget over** med årsagen, så en forkert række aldrig forsvinder i stilhed.
:::

| Kolonne | Hvad den angiver |
| ------ | ------------ |
| `name` | Gruppens navn. Påkrævet. |
| `parentName` | Navnet på den gruppe, denne er indlejret i. |
| `description` | Gruppens beskrivelse. |
| `isExpandedByDefault` | Om sektionen starter åben for besøgende. |
| `showCurrentStatus` | Om der vises en status ved siden af gruppeoverskriften. |
| `showUptimePercent` | Om der vises en oppetidsprocent ved siden af gruppen. |
| `uptimePercentPrecision` | Hvor mange decimaler den procent bruger. |
| `viewMode` | `List` eller `Grid`. |
| `rowAxisLabel` | Rækkedimensionens navn for en gittergruppe. |
| `rowAxisValues` | Rækkeværdierne for en gittergruppe. |
| `columnAxisLabel` | Kolonnedimensionens navn for en gittergruppe. |
| `columnAxisValues` | Kolonneværdierne for en gittergruppe. |
| `statusAggregation` | `Worst Status`, `Partial Outage`, `Threshold` eller `Best Status`. |
| `offlineThresholdPercent` | Offline-procent (1 til 100), når `statusAggregation` er `Threshold`. |

Importen opretter grupper, ikke ressourcer: tilføj monitorer bagefter med **Tilføj monitor**, **Tilføj flere** eller en monitorregel.

## Fejlfinding

:::details "This monitor is already added to this status page"
En side viser hver monitor én gang, også på tværs af grupper. Monitoren har allerede en ressource, måske i en anden gruppe eller tilføjet af en monitorregel. Søg efter den i navigatoren, slet den ressource, og tilføj monitoren, hvor du vil have den.
:::

:::details "A status page resource needs a monitor or a monitor group to show"
API'et, Terraform eller et script sendte en ressource uden monitor og uden monitorgruppe, eller en ændring, der tømmer det, den viser. Send `monitorId` eller `monitorGroupId`, en af de to. For at rette en ressource mod den anden slags sender du den nye i samme ændring: den gamle tømmes. Ressourcer, der ikke viste nogen af dem før denne regel, blev aldrig vist for besøgende, og en opgradering sletter dem.
:::

:::details En monitor, jeg har tilføjet, vises ikke på statussiden
Tjek, om monitoren er arkiveret: en arkiveret monitors række udelades, indtil du tager den ud af arkivet. Tjek også gruppen: en gruppe, der er sat til at starte sammenfoldet (**Udvid på statusside som standard** slået fra), skjuler sine rækker, indtil en besøgende åbner den.
:::

:::details Der er ingen knap Tilføj monitor i en gittergruppe
Gitteret har endnu ingen rækker eller kolonner. Klik på **Opsæt gitteret**, tilføj akseværdierne i sektionen **Layout**, og **Tilføj monitor** kommer tilbage.
:::

:::details Jeg kan ikke trække rækker
Ryd feltet **Search in {group}...**: omrokering er slået fra, mens panelet er filtreret. Gittergrupper omrokeres aldrig ved at trække.
:::

## Næste skridt

:::cards
- [Statusside – branding og domæner](/docs/status-pages/branding-and-domains): Logo, favicon, historikdiagrammets farver og dit eget domæne.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): Hvem der får besked, når disse ressourcer ændrer sig.
- [Én statusside pr. målgruppe](/docs/status-pages/one-status-page-per-audience): Den samme monitor på mange sider og en hændelse, der kun når nogle af dem.
- [Offentlig API](/docs/status-pages/public-api): Læs ressourcer, grupper og oppetid som JSON.
:::
