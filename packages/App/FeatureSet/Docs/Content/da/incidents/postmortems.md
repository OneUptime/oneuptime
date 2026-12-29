# Postmortem-analyser

En postmortem er gennemgangen efter en hændelse: hvad der skete, hvorfor, hvad det kostede dine brugere, og hvad der ændres nu. I OneUptime skriver du den på selve hændelsen. Dit team skriver den sammen: alle, der har den åben, ser hver ændring, mens den skrives, og kan kommentere dens ord og nævne de personer, den har brug for. Den kan starte fra din egen skabelon eller fra et udkast fra OneUptime AI, og den kan offentliggøres på din statusside som hændelsens afsluttende opdatering. Hver postmortem har også en status, og **Hændelser → Postmortem-analyser** viser postmortem for hver hændelse, så du kan se, hvilke der stadig mangler.

:::cards
- [Skriv en postmortem](#skriv-en-postmortem): På hændelsens Postmortem-side, sammen og live.
- [Kommentér og nævn personer](#kommentér-og-nævn-personer): Drøft dens ord, og hent de personer ind, den har brug for.
- [Versionshistorik](#versionshistorik): Hver tidligere version, til at sammenligne og gendanne.
- [Start fra en skabelon eller et AI-udkast](#start-fra-en-skabelon-eller-et-ai-udkast): Din disposition, eller en som OneUptime AI udfylder.
- [Offentliggør den på din statusside](#offentliggør-den-på-din-statusside): Vis den til kunderne, og giv abonnenter besked én gang.
- [Følg, hvor langt hver postmortem er](#følg-hvor-langt-hver-postmortem-er): Ikke startet, Kladde, Fuldført eller en status, du selv laver.
- [Se alle postmortems](#se-alle-postmortems): Filtrér efter ejer, alvorlighed og status for at finde dem, der stadig mangler.
- [Følg op på handlingspunkter](#følg-op-på-handlingspunkter): Hvad teamet vil gøre, hvem der ejer hvert punkt, og hvad det blev til.
- [Postmortems for episoder](#postmortems-for-episoder): Én gennemgang for en gruppe hændelser.
:::

## Sådan bliver en postmortem til

En postmortem har tre dele, alle på hændelsen: det, den siger, som dit team skriver sammen, og som OneUptime gemmer som hændelsens postmortem-note, i Markdown; dens vedhæftninger, som skærmbilleder og rapporter; og om den er på din statusside. De ligger på hændelsens side **Postmortem** under **Undersøgelse** i dens sidemenu. Det, den siger, står på kortet **Postmortem** sammen med dens kommentarer og tidligere versioner; dens vedhæftninger og statussiden ligger på kortet **Offentliggørelse** under det. En postmortem har også en status, der siger, hvor langt den er nået, og ejere: hændelsens ejere.

```mermaid title="Fra en løst hændelse til en offentliggjort postmortem"
flowchart TB
    R["Hændelsen er løst"] --> A["OneUptime AI skriver et<br/>udkast, når udkast<br/>er slået til"]
    R --> W["Eller du starter: tom,<br/>skabelon eller AI"]
    A --> E["Dit team skriver den<br/>sammen"]
    W --> E
    E --> P{"Offentliggør på<br/>statussiden?"}
    P -->|"Ja"| S["Statussiden viser den"]
    S --> N["Abonnenter får<br/>besked én gang"]
    P -->|"Nej"| K["Den bliver i dit team"]
```

## Skriv en postmortem

:::steps
### Åbn postmortem

Åbn hændelsen, og klik på **Postmortem** under **Undersøgelse** i dens sidemenu. Kortet **Postmortem** viser postmortemmens **Status** og **Ejere** og under dem de fakta, den skrives ud fra, aflæst på hændelsen: dens **Alvorlighed**, hvornår den er **Startet**, og dens **Tid til bekræftelse** og **Tid til løsning**. Mens hændelsen stadig er åben, vises det også, hvor længe den har varet indtil nu (**Varede**). Når den er løst, vises **Varede** kun, hvis den er blevet genåbnet og løst igen, for ellers er varigheden lig med tiden til løsning. **Tilføj ejere** ved siden af ejerne gør en af projektets personer eller teams til ejer af hændelsen lige der.

### Begynd at skrive

Klik i postmortem under fakta, og skriv. Markér ord for at formatere dem: en menu over dem, eller under dem på en touchskærm, tilbyder **Fed**, **Kursiv**, **Gennemstreget**, **Kode** og **Link**. Overskrifter, lister, opgavelister, tabeller og citater er blokke. Skriv `/` for at tilføje en blok: **Hændelsestidslinje** indsætter hændelsens statusændringer og noter som en tabel, ældste først, og **Postmortem-afsnit** de afsnit, en postmortem besvarer, fra resuméet til erfaringerne, hver med en linje, der siger, hvad der hører til der. Så længe postmortem er tom, tilbyder **Start med** under den det samme og desuden en skabelon eller et udkast fra OneUptime AI: se [Start fra en skabelon eller et AI-udkast](#start-fra-en-skabelon-eller-et-ai-udkast).

Klik på et link for at følge det: et kort under det viser, hvor det fører hen, og et klik på adressen åbner det i en ny fane. Ved siden af adressen ændrer **Rediger link**, hvor det fører hen, og **Fjern link** lader ordene stå som almindelig tekst. Ctrl+klik (⌘+klik på en Mac) eller et klik med den midterste museknap åbner et link med det samme, ligesom Alt+Enter (⌥↵ på en Mac) med markøren i linket. Alle, der kun kan læse postmortem, åbner et link med et klik.

### Skriv den sammen

Alle, der har postmortem åben, kan skrive den på samme tid: hver ændring vises for de andre, mens den skrives, med skribentens markør og navn. Kortets hoved viser, hvem der ellers har den åben, og om dine ændringer er gemt: **Gemmer…** og derefter **Gemt**.

### Tilføj billeder

Indsæt et skærmbillede dér, hvor det hører til, eller træk billeder dertil fra din computer. Du kan også skrive `/` og vælge **Upload billede**. Et billede må fylde op til 10 MB. De andre ser det få sekunder efter, at det er uploadet. Klik på et billede for at ændre dets størrelse eller fjerne det.

Alle, der kan læse postmortemet, ser dets billeder: dit team og, når postmortemet er offentliggjort dér, de besøgende på din statusside.

### Vedhæft filer

Rapporter, tidslinjer og andre filer hører til på kortet **Offentliggørelse** under postmortem: klik på **Rediger offentliggørelse**, tilføj dem under **Postmortem-vedhæftninger**, og klik på **Gem ændringer**.
:::

Der er ingen Gem-knap: hver ændring gemmes, mens den skrives. Hændelsens postmortem-note følger med tre sekunder efter, at skrivningen holder pause, og mindst hvert 20. sekund, mens den fortsætter, så statussiden, OneUptime AI og API'et læser det, dit team skrev. De første ord flytter postmortemmens status fra **Ikke startet** til **Kladde**: se [Sådan flytter en postmortem sig](#sådan-flytter-en-postmortem-sig).

En redigeringssession slutter, når ingen har redigeret postmortem i to minutter. En session, der ændrede den, registreres én gang i hændelsens feed med postmortem, som den lyder på det tidspunkt, og postes i hændelsens Slack- eller Microsoft Teams-kanal, hvis den har en. Den gemmes også som en version: se [Versionshistorik](#versionshistorik). Så længe postmortem ikke er offentliggjort, hører ingen abonnent på statussiden om den. The entry is one line with a link to the postmortem, rather than the postmortem itself.

At skrive en postmortem kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med tilladelsen Edit Incident. Alle, der kan læse hændelsen, kan læse dens postmortem. Den, der ikke kan skrive den, ser **Kun visning** i kortets hoved og postmortem, som den er skrevet.

For at skrive uden andet på skærmen skal du klikke på **Fuld skærm**, den firkantede knap ved siden af **⋯** i kortets hoved, eller i menuen **⋯**. Postmortem fylder så vinduet under en bjælke, der navngiver hændelsen og hele tiden viser, hvem der ellers har den åben, om dine ændringer er gemt, kommentarerne og menuen **⋯**. På en bred skærm bliver kommentarerne ved siden af postmortem og ruller med den. Intet åbnes igen på vej ind eller ud: de ord, du læste, bliver, hvor de var, og det samme gør en kommentar, du var ved at skrive. **Afslut fuld skærm**, eller Esc, bringer den tilbage til siden; et Esc, der lukker en menu, en dialog eller listen `/`, gør kun det. Alle, der kan læse postmortem, kan læse den i fuld skærm.

## Kommentér og nævn personer

Drøft postmortem der, hvor den skrives. **Kommentarer**, ved siden af postmortem på en bred skærm og ellers under den, viser de åbne tråde: først dem på postmortemmens ord i den rækkefølge, ordene kommer i, derefter dem på hele postmortem. Panelet vises, mens der er åbne tråde, og knappen med deres antal i kortets hoved, **Vis kommentarer** eller **Skjul kommentarer**, viser og skjuler det.

Ved siden af en lang postmortem ruller kommentarerne med, mens du læser: trådene om den tekst, der er på skærmen, kommer til syne med en streg langs kanten. Ruller du i kommentarerne, eller åbner du en tråd, bliver de, hvor de er, indtil du ruller i postmortem igen; et svar, du er ved at skrive, forbliver synligt, indtil du sender det. **3 tråde ovenfor** og **4 tråde nedenfor**, over og under listen, tæller de åbne tråde, der ikke kan ses, og et klik går til dem.

- For at kommentere nogle ord skal du markere dem og klikke på **Kommentar** i menuen over dem. Ordene forbliver fremhævet, mens tråden er åben: klik på dem for at åbne tråden, eller klik på tråden for at finde dem: de kommer til syne og lyser op et øjeblik.
- For at kommentere hele postmortem skal du klikke på **Kommentér postmortem**, plusknappen øverst i **Kommentarer**. På en postmortem, som ingen har kommenteret endnu, åbner **Vis kommentarer** panelet **Kommentarer** med feltet til den første kommentar.
- **Svar** under en tråd besvarer den, og **Løs**, fluebenet på dens første kommentar, lukker den. **Vis løste tråde** viser de lukkede, hver med, hvem der løste den, og **Genåbn**, som står i stedet for **Løs**, åbner en igen.
- I en kommentars menu **⋯** kan dens forfatter redigere den med **Rediger**, og dens forfatter, en Projektejer eller en Projektadministrator kan slette den med **Slet**. Slettes den kommentar, der starter en tråd, slettes dens svar også.

For at nævne nogen skal du skrive `@` og en del af personens navn, i postmortem eller i en kommentar, og vælge personen blandt projektets personer. Personen får besked på e-mail og push med ordene omkring omtalen og et link til postmortem, medmindre vedkommende ændrer sin indstilling **Nævnt i en postmortem** under **Brugerindstillinger → Notifikationsindstillinger** på fanen **Hændelser**.

- En kommentar giver de personer, den nævner, besked inden for et minut, hver af dem én gang, også når den redigeres senere.
- Postmortem giver dem besked, når dens redigeringssession slutter, så et navn, der skrives og slettes igen, giver ingen besked, og den, den har nævnt før, får ikke besked igen. The message names the person who mentioned them, even when others edited the postmortem after them.
- Kun medlemmer af projektet, der kan læse hændelsen, får besked, aldrig den person, der nævnte dem.

At kommentere kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med den tilsvarende tilladelse til postmortem-kommentarer: Create Postmortem Comment til at kommentere og svare, Edit Postmortem Comment til at redigere dine egne kommentarer og løse eller genåbne tråde, og Delete Postmortem Comment til at slette dine egne. At læse kommentarer kræver det samme som at læse hændelsen. En privat hændelses kommentarer er ligesom hændelsen kun synlige for de brugere, der ejer den, medlemmerne af de teams, der ejer den, Projektadministratorer og Projektejere.

## Versionshistorik

**Versionshistorik** i menuen **⋯** på kortet **Postmortem** viser postmortemmens tidligere versioner, nyeste først:

- én, hver gang en redigeringssession, der ændrede den, slutter, mærket med, hvornår den sluttede, og hvem der redigerede den sidst;
- én markeret **Før den blev erstattet**, hver gang en skabelon, et AI-udkast eller en gendannelse erstattede det, den sagde;
- dem, dit team har gemt. For at gemme en skal du skrive et navn over **Gem version**, for eksempel **Sendt til kunden**, og klikke på knappen: versionen gemmer postmortem, som den lyder nu.

Klik på en version for at læse den: **Ændringer siden da** viser de linjer, der er tilføjet og fjernet siden, og **Som den lød** viser versionen, som den var. **Gendan denne version** får postmortem til at lyde, som den gjorde dengang, for alle, der skriver den. Det, den sagde lige før, gemmes først som en version, så en gendannelse også kan fortrydes.

For at bruge postmortem et andet sted skal du åbne den samme menu **⋯**: **Kopiér som Markdown** kopierer den, som den lyder nu, **Download som Markdown** gemmer den som en fil opkaldt efter hændelsen, for eksempel `incident-42-postmortem.md`, og **Udskriv eller gem som PDF** åbner din browsers udskriftsdialog, hvor du kan udskrive den eller gemme den som PDF. Kun postmortem udskrives: hændelsens navn og de fakta, den er skrevet ud fra, og derefter det, den siger, uden dens kommentarer. Udskriver du siden fra din browser med Ctrl+P (⌘P på en Mac), udskrives det samme. Alle, der kan læse postmortem, kan gøre alle tre ting.

At gemme en version kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med tilladelsen Create Postmortem Version, og at gendanne en kræver desuden, at man kan skrive postmortem. At læse versioner kræver det samme som at læse hændelsen. En version ændres aldrig, og kun Projektejere og Projektadministratorer kan slette en, via API'et.

## Start fra en skabelon eller et AI-udkast

**Anvend skabelon** og **Generate with AI** udfylder postmortem for dig. De ligger i menuen **⋯** på kortet **Postmortem** og i **Start med** under postmortem, så længe den er tom: **Anvend skabelon**, så snart projektet har en postmortem-skabelon, og **Generate with AI**, så længe AI er slået til for projektet. En tom postmortem får skabelonen eller udkastet med det samme, for alle, der skriver den: læs den, og ret den, som du ville rette dine egne ord. En skrevet postmortem spørger først med **Erstat postmortem?**: **Erstat** erstatter det, den siger, for alle, der skriver den, og gemmer det, den sagde, i dens versionshistorik, markeret **Før den blev erstattet**, så du kan gendanne det. Se [Versionshistorik](#versionshistorik).

### Anvend en skabelon

**Anvend skabelon** vises, så snart projektet har en postmortem-skabelon. Du opretter dem under **Hændelser → Indstillinger → Skabeloner og noter → Postmortem-skabeloner**: se [Postmortem-skabeloner](/docs/incidents/settings#postmortem-skabeloner). På OneUptime Cloud kræver skabeloner Growth-planen.

Klik på **Anvend skabelon**, vælg en under **Vælg skabelon** i dialogen **Anvend postmortem-skabelon**, og klik på **Anvend skabelon**. Har projektet kun én skabelon, er den allerede valgt.

### Generér den med AI

Klik på **Generate with AI**. Dialogen **Lav postmortem med AI** tilbyder en disposition under **Vælg skabelon**: **Standard Postmortem**, **Detailed Technical Postmortem** eller **Brief Postmortem**, og derefter dine egne postmortem-skabeloner. **Template Preview** viser dispositionen, og du kan ændre den, før du genererer.

Klik på **Generate with AI** nederst i dialogen. OneUptime AI læser hændelsen (dens beskrivelse, grundårsag og afhjælpning, dens statustidslinje, dens offentlige og private noter, beskederne i dens Slack- eller Microsoft Teams-kanal og det, der blev sagt i [dens opkald](/docs/workspace-connections/video-calls#transskriptioner-af-opkald)) og skriver postmortem efter din disposition. Den sættes ind på samme måde som en skabelon.

At generere kræver, at AI er slået til for projektet under **Projektindstillinger → AI → AI-funktioner**, og en LLM-udbyder: se [LLM-udbydere](/docs/ai/llm-provider). Det kræver også rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med tilladelsen Edit Incident: den, der kan skrive postmortem, kan også generere den.

### Lad OneUptime AI skrive et udkast, når en hændelse løses

Med **Skriv et udkast til en postmortem, når en hændelse er løst** slået til skriver OneUptime AI et udkast til postmortem, hver gang en hændelse løses, gemmer det som noten og poster det i hændelsens feed, så dit team kan gennemgå det. Kontakten ligger under **Hændelser → AI → Indstillinger** og er slået til for nye projekter.

- Den erstatter aldrig en note, der allerede er skrevet.
- Den skriver aldrig i en postmortem, der allerede er offentliggjort, hvor udkastet ville nå statussiden ugennemgået.
- Når dit team skriver eller offentliggør postmortemmen, mens udkastet bliver skrevet, bliver postmortemmen, som den er. Udkastet gemmes i dens [versionshistorik](#versionshistorik) som **Draft by OneUptime AI**, så du kan læse eller gendanne det, og hændelsens feed siger det.
- Den kræver, at AI er slået til for projektet, og stopper resten af dagen, når projektet når sine daglige AI-grænser. Se [Automatisk postmortem](/docs/ai/ai-sre#automatisk-postmortem).
- Er transskriptionen af hændelsens opkald stadig på vej, når hændelsen løses, venter den, til OneUptime AI har læst den, så udkastet medtager, hvad der blev sagt i opkaldet: op til seks timer, mens udbyderen forbereder transskriptionen. Se [Optag og transskribér hvert opkald](/docs/workspace-connections/video-calls#optag-og-transskribér-hvert-opkald).

#### Vælg, hvilke hændelser der får et udkast, og dets skabelon

Uden regler får hver løst hændelse et udkast i OneUptime AI's standardopbygning. **Postmortem-regler** under **Yderligere indstillinger** på samme side ændrer det:

- En regel matcher **Alle hændelser** eller **Kun hændelser, der opfylder betingelserne** på monitorer, alvorligheder, labels, monitorlabels, titel og beskrivelse, som en AI-regel gør.
- Dens **Skabeloner** er de postmortem-skabeloner, udkastet må følge. Uden nogen følger udkastet standardopbygningen; med én følger det den skabelon; med flere den, som OneUptime AI finder passer bedst til hændelsen. Udkastets indlæg i feedet nævner den skabelon, det fulgte.
- Dens **LLM-udbyder** under **Flere felter** er den udbyder, OneUptime AI skriver udkastet og vælger dets skabelon med. Med ingen valgt er det projektets standardudbyder, ellers den globale. Udkastets indlæg i feedet nævner den udbyder, en regel valgte, eller den, der blev brugt i stedet, og hvorfor. Se [Hvilken LLM-udbyder en regel bruger](/docs/ai/ai-sre#hvilken-llm-udbyder-en-regel-bruger).
- Den første aktiverede regel, der matcher hændelsen, afgør det, regnet fra toppen af listen: træk en regel for at flytte den. En hændelse, som ingen regel matcher, får intet udkast, og det får ingen hændelse, så længe reglerne ikke kan læses.
- **Skriv et udkast til en postmortem, når en hændelse er løst** er stadig den eneste kontakt, der slår udkast fra. Regler afgør kun de udkast, OneUptime AI skriver af sig selv: **Generate with AI** tilbyder alle opbygninger, uanset hvad reglerne siger.
- Det kræver rollen Projektejer eller Projektadministrator at oprette, redigere og omsortere regler. På OneUptime Cloud kræver skabeloner Growth-planen: under den afgør reglerne stadig, hvilke hændelser der får et udkast, og hvert udkast følger standardopbygningen.

## Offentliggør den på din statusside

En offentliggjort postmortem er hændelsens afsluttende opdatering til dine kunder: statussiden viser noten, fremhævet i hændelsens tidslinje, med dens vedhæftninger til download. Mens den er offentliggjort, når det, dit team skriver, også statussiden, et par sekunder efter at skrivningen holder pause.

:::steps
### Klik på Rediger offentliggørelse

Klik på **Rediger offentliggørelse** på kortet **Offentliggørelse** under postmortem. Dialogen spørger om alt på én side: **Postmortem-vedhæftninger** og derefter **Offentliggør på statussiden**, som er slået fra, så postmortem bliver i dit team.

### Slå Offentliggør på statussiden til

Slå **Offentliggør på statussiden** til. Der vises to felter mere: **Underret abonnenter**, som er slået til, og **Postmortem offentliggjort den**, som står på nu.

### Bestem, hvem der får besked, og hvornår den vises

Slå **Underret abonnenter** fra for at offentliggøre uden at give abonnenter besked. Ændr **Postmortem offentliggjort den** for at vise et andet tidspunkt ved siden af postmortem.

### Offentliggør

Klik på **Gem ændringer**. Kortet viser nu **Postmortem synlig på statussiden?**, **Underret abonnenter**, **Abonnentnotifikationsstatus** og **Postmortem offentliggjort den**.
:::

Det, der afgør, om kunderne ser den og hører om den:

- **Hændelsen skal være på statussiden.** En statusside viser kun en postmortem på en hændelse, den viser: **Synlig på statussiden** slået til, og hændelsen ikke privat.
- **Noten skal sige noget.** En postmortem, der offentliggøres med en tom note, vises ikke, og ingen får besked.
- **Abonnenter får besked én gang**, første gang statussiden viser postmortem. At gemme den igen, eller redigere den, mens den er offentliggjort, opdaterer siden uden at give nogen besked. At tage den af og offentliggøre den igen giver dem besked igen. En postmortem, der offentliggøres, mens dens hændelse er skjult, sendes, når hændelsen gøres synlig.
- **Underret abonnenter læses, når notifikationen sendes.** At slå den til, efter at postmortem er offentliggjort, sender intet.

**Abonnentnotifikationsstatus** viser, om notifikationen er sendt, og tilbyder **Prøv igen**, når den mislykkedes. Se [Postmortem](/docs/status-pages/subscribers#hændelsens-postmortem) for hvert tilfælde, og [Prøv igen og send igen](/docs/status-pages/subscribers#prøv-igen-og-send-igen).

**Postmortem offentliggjort den** er også det tidspunkt, hvor postmortem regnes som offentliggjort for målingen **Tid til postmortem**: se [Færdige målinger](/docs/incidents/settings#færdige-målinger).

## Følg, hvor langt hver postmortem er

Hver hændelses postmortem har en af projektets postmortem-statusser, vist under **Status** øverst på dens kort **Postmortem**. Et nyt projekt har fire. En postmortem i **Ikke startet** eller **Kladde** mangler stadig; en i **Fuldført** eller **Ikke nødvendig** gør ikke:

| Status | Hvad den betyder | Mangler stadig |
| --- | --- | --- |
| **Ikke startet** | Ingen har skrevet denne postmortem endnu. | Ja |
| **Kladde** | Postmortem er ved at blive skrevet. | Ja |
| **Fuldført** | Postmortem er skrevet og færdig. | Nej |
| **Ikke nødvendig** | Denne hændelse har ikke brug for en postmortem. | Nej |

### Sådan flytter en postmortem sig

OneUptime flytter en postmortem af sig selv på tre tidspunkter:

- En ny hændelses postmortem starter i **Ikke startet**, eller i **Kladde**, når hændelsen erklæres med en note, eller i **Fuldført**, når den note offentliggøres samtidig.
- Den første note i en postmortem i **Ikke startet** flytter den til **Kladde**, uanset om nogen skriver den, anvender en skabelon, eller OneUptime AI skriver et udkast.
- Når den offentliggøres på statussiden, flyttes den til **Fuldført**, medmindre den allerede er færdig.

Den flytter sig aldrig tilbage: at tømme noten eller tage postmortem af statussiden lader dens status blive, hvor den er. En status, som nogen vælger i samme gemning, gælder altid.

### Flyt den selv

Klik på statussen, på hændelsens side **Postmortem** eller i dens række på listen over postmortems, og vælg en under **Flyt postmortem til**. Postmortem flyttes med det samme. At flytte en postmortem kræver de roller, der skriver en, og alle, der kan læse hændelsen, kan se, hvor langt dens postmortem er.

### Lav dine egne statusser

Har din proces et trin for sig selv, for eksempel en gennemgang, så tilføj en status til det. Åbn **Hændelser → Indstillinger → Skabeloner og noter → Postmortem-statusser**, klik på **Opret Postmortem-status**, og giv den et navn, for eksempel **Til gennemgang**, en farve og en beskrivelse. En ny status kommer lige over **Fuldført**; træk en status for at ændre dens placering. På OneUptime Cloud kræver det planen **Growth** eller højere at tilføje eller ændre en status.

Hvor en status står, afgør, hvad den tæller som, vist under **Tæller som**: over **Kladde** som **Ikke startet**, fra **Kladde** og nedad som **I gang**, fra **Fuldført** og nedad som **Færdig**, og så mangler den ikke længere. **Til gennemgang**, imellem dem, mangler stadig; **Ikke nødvendig**, under **Fuldført**, gør ikke.

**Ikke startet**, **Kladde** og **Fuldført** er indbyggede, fordi OneUptime flytter postmortems til dem: du kan omdøbe dem og give dem en anden farve, men ikke slette eller arkivere dem, og de beholder deres rækkefølge. Arkiver en status, du ikke bruger længere, fra menuen **⋯** i dens række: ingen kan flytte en postmortem til den igen, postmortems i den bliver der, indtil nogen flytter dem, og listen filtrerer stadig efter den. **Arkiverede postmortem-statusser**, foldet sammen under tabellen, viser dem, med **Fjern fra arkivet** til at hente en tilbage. At oprette, redigere og slette statusser kræver rollen Projektejer, Projektadministrator eller Hændelsesadministrator, eller en brugerdefineret rolle med den tilsvarende tilladelse til postmortem-statusser.

## Se alle postmortems

**Hændelser → Postmortem-analyser** viser postmortem for hver hændelse i projektet, den nyeste først, med kolonnerne **Hændelse**, **Titel**, **Postmortem-status**, **Alvorlighed**, **Ejere** og **Erklæret**. **Vis** i en række åbner hændelsens side **Postmortem**.

Over listen tæller en flise pr. status de postmortems, der er i den. Klik på en flise for kun at vise dem, og klik igen for at vise dem alle.

Filtrér listen med chippene over den: **Ejer**, en person eller et team; **Alvorlighed**; **Postmortem-status**; **Hændelsesstatus**; **Etiketter**; og **Berørte ressourcer**. For at se, hvilke postmortems et team stadig skylder for dine alvorligste hændelser, vælger du teamet under **Ejer**, alvorligheden under **Alvorlighed**, og **Ikke startet** og **Kladde** under **Postmortem-status**. Filtrene står i sidens adresse, så du kan gemme listen som bogmærke eller dele den.

For at ændre mange på én gang skal du vælge dem og åbne **Massehandlinger**: **Skift postmortem-status** flytter dem alle til én status, for eksempel **Ikke nødvendig** for hændelser, der ikke har brug for en, og **Tilføj ejer** og **Fjern ejer** ændrer, hvem der ejer dem.

## Følg op på handlingspunkter

En postmortems handlingspunkter er det, dit team vil gøre, så hændelsen ikke sker igen. Hvert af dem er en post på hændelsen med en ejer, en prioritet, en frist og en status, så ingen af dem forbliver en linje i noten, som ingen følger op på. Kortet **Handlingspunkter** ligger under kortet **Postmortem** på hændelsens side **Postmortem**.

- For at tilføje et skal du skrive det i linjen under listen og klikke på **Tilføj handlingspunkt**.
- For at give et en ejer skal du vælge **Tildel til mig** eller **Tildel til en anden** i dets menu **⋯**.
- For at give et en frist skal du vælge **Rediger handlingspunkt** i dets menu **⋯** og angive dets **Frist**. Et åbent handlingspunkt, hvis frist er overskredet, viser med rødt, at det er forsinket.
- For at vise, hvilke der er vigtigst, skal du angive deres **Prioritet** i den samme dialogboks: **Høj**, **Middel** eller **Lav**. Den er valgfri.
- For at vise, hvor arbejdet følges, f.eks. i en sag i Jira eller ServiceNow, skal du skrive dens adresse i **Link** i den samme dialogboks. Handlingspunktet viser den så som et link, der åbner i en ny fane. [En arbejdsgang kan udfylde det](#hold-jira-eller-servicenow-opdateret).
- For at lukke et skal du sætte flueben ved det, når det er udført. **Markér som »Udføres ikke«** i dets menu **⋯** lukker det, når teamet beslutter ikke at gøre det, og **Genåbn** åbner det igen. Hvert punkt viser, hvem der lukkede det og hvornår.

Kortet viser, hvor mange der er udført, uden at medregne dem, der er markeret som **Udføres ikke**. Når et handlingspunkt tilføjes, lukkes eller overdrages, registreres det i hændelsens feed.

### Følg op på de handlingspunkter, din note nævner

OneUptime AI's udkast og alle postmortem-skabeloner slutter med et afsnit med handlingspunkter: en tjekliste eller en tabel med kolonnerne `Owner`, `Priority` og `Due Date`. Når noten har et, nævner kortet de punkter, hændelsen ikke følger endnu, med en knap, der tilføjer dem alle. Hvert punkt bliver et handlingspunkt:

- et afkrydset punkt bliver et udført handlingspunkt;
- en frist, som noten skriver som en dato, f.eks. 2026-11-20, bliver punktets frist i din tidszone;
- en prioritet `High`, `Medium` eller `Low` bliver punktets prioritet, og det første link i det bliver dets link;
- et punkt med samme titel som et handlingspunkt, der allerede følges, udelades, så det tilføjer intet at gøre det igen.

Afsnittets overskrift kan være `Action Items`, `Follow-ups`, `Next Steps` eller `How We Prevent It` eller de samme ord på et andet af dashboardets sprog.

### Gør et handlingspunkt til en pull request, en test eller en monitor

Hvert åbent handlingspunkt kan via sin menu **⋯** blive til det, det beder om:

| Handling | Hvad der sker |
| --- | --- |
| **Åbn pull request med AI** | OneUptime AI foretager ændringen i et repository, du vælger, og åbner en pull request til gennemsyn. Hændelsen og dens postmortem følger med anmodningen. |
| **Skriv en test med AI** | OneUptime AI skriver en test, der ville have fanget hændelsen, i repositoriets eget testframework, og åbner en pull request med den. |
| **Opret monitor** | **Opret monitor** åbner med handlingspunktets navn. Når monitoren er oprettet, nævner handlingspunktet den og er udført. |

Handlingspunktet viser derefter, hvad det blev til: hvor langt dets opgave er, f.eks. **Opgave i gang** eller **Pull request åben**, med link til opgaven i [Kode](/docs/ai/ai-agent), og dets pull request; eller monitoren. Når pull requesten flettes, er handlingspunktet udført af sig selv, og hændelsens feed siger det.

De to AI-handlinger kræver, at AI er slået til for projektet, og et repository, som OneUptime AI kan arbejde i. Er der ikke forbundet noget, tilbyder menuen **Forbind et repository** i stedet. En anmodning kræver det samme som en anmodning i Kode, plus tilladelse til at redigere handlingspunktet.

For en privat hændelse læses opgaven og dens pull request kun af dem, der må læse hændelsen. Anmodningen nævner kun hændelsen ved dens nummer og beder OneUptime AI om at holde den ude af pull requesten, som alle med adgang til repositoryet læser.

### Se alle handlingspunkter

**Hændelser → Handlingspunkter** viser alle postmortems' handlingspunkter på tværs af projektet med den tidligste frist først, hver med sin hændelse, ejer, prioritet, frist, status og sit link. Klik på kolonnen **Prioritet** for at få de vigtigste øverst. Filtrér listen efter **Status**, **Ejer**, **Prioritet** og **Frist**, og **Vis** i en række åbner hændelsens side **Postmortem**.

At læse handlingspunkter kræver det samme som at læse hændelsen. At tilføje, ændre og slette dem kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med den tilsvarende tilladelse til postmortem-handlingspunkter. En privat hændelses handlingspunkter er ligesom hændelsen kun synlige for de brugere, der ejer den, medlemmerne af de teams, der ejer den, Projektadministratorer og Projektejere.

### Hold Jira eller ServiceNow opdateret

Følger dit team sit arbejde i et andet værktøj, opretter en [arbejdsgang](/docs/workflows/index) en sag der for hvert handlingspunkt og sætter sagens adresse ind som dets **Link**. OneUptime har ingen indbygget synkronisering: Intet forlader det, medmindre en arbejdsgang, du slår til, sender det.

Til Jira kan du starte fra to skabeloner under **Jira** i dialogboksen **Opret en arbejdsgang**:

- **Create a Jira issue when a postmortem action item is added** opretter en sag for hvert nyt handlingspunkt.
- **Close the postmortem action item when its Jira issue is done** lukker handlingspunktet i OneUptime, når arbejdet er færdigt i Jira.

[Skabeloner til handlingspunkter](/docs/integrations/jira#skabeloner-til-handlingspunkter) fortæller, hvad hver af dem har brug for.

Til ServiceNow eller et andet værktøj med et API bygger du arbejdsgangen af tre blokke:

1. Triggeren **Ved oprettelse: Postmortem-handlingspunkt**. Klik på **Tilføj felt** under **Felter, der sendes videre**, og vælg det, sagen har brug for, f.eks. **Beskrivelse** og **Prioritet**.
2. En **API-kald POST (JSON)**-blok, der opretter sagen, som [ServiceNow](/docs/integrations/servicenow#opret-posten) viser for en hændelse. Sæt dens **Identifier** til `create-ticket`.
3. En **Opdater Postmortem-handlingspunkt (én post)**-blok, der skriver sagens adresse tilbage. Sæt dens **Forespørgsel** til `{"_id": "{{local.components.incident-postmortem-action-item-on-create-1.returnValues.model._id}}"}` og dens **Data (JSON-objekt)** til:

   ```json
   {
     "link": "https://your-instance.service-now.com/incident.do?sys_id={{local.components.create-ticket.returnValues.response-body.result.sys_id}}"
   }
   ```

For at lukke handlingspunktet fra det andet værktøj lader du det kalde en anden arbejdsgang med en **Webhook**-trigger, som finder handlingspunktet på dets `link`, ligesom den anden Jira-skabelon gør.

Ingen arbejdsgang starter for en privat hændelses handlingspunkter, så de bliver i OneUptime.

## Postmortems for episoder

En hændelsesepisode har også en side **Postmortem** under **Undersøgelse**: én gennemgang for alle hændelser i episoden. Klik på **Rediger obduktion** for at skrive den, og på **Gem ændringer** for at gemme den: en episodes postmortem skrives i en dialog, ikke sammen, og har hverken kommentarer eller versionshistorik. **Anvend skabelon** og **Generate with AI** på dens kort åbner den dialog med postmortem udfyldt, så du kan læse og rette den, før du gemmer, og AI læser episoden og dens medlemshændelser.

En episodes postmortem er kun noten: den har ingen vedhæftninger, og ingen statusside viser den. OneUptime AI skriver ikke et udkast af sig selv, når en episode løses. At generere en kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med tilladelsen Edit Incident Episode. Den har heller ingen status, og listen over postmortems udelader den.

Advarsler og vedligeholdelseshændelser har ingen postmortem.

## Via API'et

En postmortem er et sæt felter på hændelsen, som læses og skrives via `/api/incident` ligesom resten af hændelsen:

| Felt | Hvad det er |
| --- | --- |
| `postmortemNote` | Det, postmortem siger, i Markdown, som dit team senest skrev det. |
| `showPostmortemOnStatusPage` | Om postmortem er offentliggjort på dine statussider. Starter som `false`. |
| `notifySubscribersOnPostmortemPublished` | Om abonnenter får besked, når den offentliggøres. Starter som `true`. |
| `postmortemPostedAt` | Det tidspunkt, statussiden viser ved siden af den. |
| `postmortemStatusId` | Postmortemmens status: en af projektets statusser, under `/api/incident-postmortem-status`. |

En `postmortemNote`, der skrives via API'et, flettes ind i den postmortem, dit team er ved at skrive: alle åbne editorer viser den med det samme, og ændringer, der endnu ikke er i noten, bevares. Hændelsens feed registrerer den med det samme.

At skrive `showPostmortemOnStatusPage` som `true` oven på en skrevet `postmortemNote` offentliggør postmortem, ligesom **Rediger offentliggørelse** gør. Det flytter også postmortem til **Fuldført**, medmindre samme skrivning sætter `postmortemStatusId`.

En postmortems kommentarer er selvstændige poster under `/api/incident-postmortem-comment`: hver med sit `incidentId`, sin `note`, `threadId` for den kommentar, den svarer på, den `quotedText`, den blev skrevet ved, de `mentionedUserIds`, den giver besked, og, på den kommentar, der starter en tråd, `isResolved`. Dens versioner ligger under `/api/incident-postmortem-version`: hver med sit `incidentId`, `markdown`, `name` og `kind` (`Saved`, `EditingSession` eller `BeforeReplace`). En version, du opretter, gemmer postmortem, som den lyder i det øjeblik, uanset hvilken `markdown` du sender.

En postmortems handlingspunkter er selvstændige poster under `/api/incident-postmortem-action-item`: hver med `incidentId`, `title`, `description`, `ownerUserId`, `priority` (`High`, `Medium` eller `Low`), `dueDate`, `link` (en `http`- eller `https`-adresse) og `status` (`Open`, `Done` eller `WontDo`). Arbejdsgange kan starte, når et oprettes, ændres eller slettes. En arbejdsgang kan også selv udfylde disse felter.

## Fejlfinding

:::details Postmortem siger Offline eller Ikke gemt
**Offline** betyder, at siden har mistet forbindelsen til OneUptime. Bliv ved med at skrive: dine ændringer bliver på siden og sendes, så snart forbindelsen er tilbage, og så står der **Gemt** igen. **Ikke gemt** betyder, at OneUptime ikke har gemt dine seneste ændringer: du kan ikke længere ændre postmortem, eller den er for stor til at blive gemt, og dens værktøjstip siger hvilket. Kopiér det, du skrev, med **Kopiér som Markdown**, før du forlader siden. En postmortem, der er for stor til at blive gemt, gemmes igen, så snart du fjerner noget af den.
:::

:::details Anvend skabelon er ikke på kortet
Projektet har endnu ingen postmortem-skabelon, eller din rolle kan ikke læse dem. Opret en under **Hændelser → Indstillinger → Skabeloner og noter → Postmortem-skabeloner**. På OneUptime Cloud kræver skabeloner Growth-planen.
:::

:::details Generate with AI siger, at AI er slået fra, eller at du mangler tilladelse
Slå AI til under **Projektindstillinger → AI → AI-funktioner**. At generere kræver rollen Projektejer, Projektadministrator, Projektmedlem, Hændelsesadministrator eller Hændelsesmedlem, eller en brugerdefineret rolle med tilladelsen Edit Incident.
:::

:::details Postmortem er ikke på statussiden
Tjek tre ting: **Offentliggør på statussiden** er slået til, noten er ikke tom, og hændelsen vises på statussiden (**Synlig på statussiden** slået til, og ikke privat).
:::

:::details Abonnenterne fik ikke besked om postmortem
**Underret abonnenter** var slået fra ved offentliggørelsen, eller hændelsen er skjult: så sendes den, så snart hændelsen gøres synlig. **Abonnentnotifikationsstatus** på kortet fortæller, hvilken det var.
:::

:::details Der kom intet AI-udkast, da hændelsen blev løst
Hændelsen havde allerede en note, postmortem var allerede offentliggjort, ingen postmortem-regel matchede den, eller **Skriv et udkast til en postmortem, når en hændelse er løst** er slået fra. AI skal være slået til for projektet, og projektet må ikke have nået sine daglige AI-grænser. Er transskriptionen af hændelsens opkald på vej, kommer udkastet, når OneUptime AI har læst den.
:::

:::details En postmortems status flyttede sig ikke, da dens note blev skrevet
Kun en postmortem i **Ikke startet**, eller i en egen status over **Kladde**, flytter sig af sig selv, ved sin første note. En, der allerede er i gang eller færdig, bliver, hvor den er, og det samme gør en status, som nogen valgte i samme gemning. Flyt den selv via dens status: se [Flyt den selv](#flyt-den-selv).
:::

## Næste trin

:::cards
- [Hændelser – Oversigt](/docs/incidents/index): Hændelsens andre sider, fra erklæring til løsning.
- [Hændelsesindstillinger og automatisering](/docs/incidents/settings): Postmortem-skabeloner og målingen af tid til postmortem.
- [Abonnenter og meddelelser](/docs/status-pages/subscribers): Alt, hvad en statusside fortæller sine abonnenter.
- [AI SRE](/docs/ai/ai-sre): Hvad OneUptime AI gør af sig selv efter en hændelse.
:::
