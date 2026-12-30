# Startside og genveje

Hjem er den første side, du ser i et projekt. Den viser med et blik, om noget har brug for dig lige nu, og fører et nyt projekt gennem den første opsætning. Denne side forklarer, hvad Hjem viser, hvordan du finder ethvert produkt, enhver side og handling i dashboardet, og de tastaturgenveje, der sparer dig for ture gennem menuerne.

:::cards
- [Hvad Hjem viser](#hvad-hjem-viser): Om noget er galt, hvad der har brug for dig, hvad projektet rummer, og alle produkter.
- [Find rundt](#find-rundt): Menuen Produkter og bjælkerne øverst på hver side.
- [Søg](#søg-efter-en-side-en-indstilling-eller-en-handling): Find enhver side, indstilling eller handling ved at skrive dens navn.
- [Tastaturgenveje](#tastaturgenveje): Gå til Hjem, Monitorer eller Hændelser med to taster.
:::

## Hvad Hjem viser

Åbn **Hjem** i bjælken øverst, eller tryk `g` og derefter `h` hvor som helst. Hjem er oversigten over dit projekt, én side uden sidemenu. Fra top til bund viser den:

1. Et søgefelt med **Erklær hændelse** og **Opret** ved siden af.
2. Én bjælke, der siger, om noget er galt, med fem tal, der tæller det, der kræver opmærksomhed.
3. **Velkommen til OneUptime 👋**, en tjekliste til et nyt projekt, indtil den er gennemført, og derefter **Mere at sætte op**, så længe der er noget tilbage.
4. **Kræver opmærksomhed**, hvert problem, der er åbent lige nu, ved navn.
5. **Dit projekt**, hvad projektet består af, og **Kommende vedligeholdelse**, når der er planlagt noget.
6. **Udforsk OneUptime**, alle produkter, én kategori ad gangen.

Mens et nyt projekts tjekliste **Velkommen til OneUptime 👋** vises, er den hele Hjem: det første, du ser, er det, du skal gøre først. En åben hændelse, eller andet der kræver nogen, vises stadig over den. Skjul tjeklisten, eller gør den færdig, så kommer resten af Hjem tilbage.

### Søg og opret

Søgefeltet åbner søgningen, ligesom `Mod` + `K`: skriv navnet på en side, monitor, hændelse, advarsel, statusside eller vagtpolitik. Se [Søg](#søg-efter-en-side-en-indstilling-eller-en-handling). **Erklær hændelse** åbner formularen, hvor du erklærer en hændelse. **Opret** tilbyder **Opret monitor**, **Planlæg vedligeholdelse** og **Opret meddelelse**. Hver af dem vises kun for dem, der må bruge den.

### Overskriften

Bjælken øverst siger med ord, hvordan det står til. Det mest presserende, der er åbent, afgør det og giver bjælken dens farve:

| Når | Hjem siger |
| --- | --- |
| En hændelse er åben | **Dine brugere er ramt**, med rødt |
| Ingen hændelse er åben, men der er åbne advarsler, monitorer, der ikke er i drift, eller SLO'er i fare | **Noget kræver opmærksomhed**, med ravgult |
| Intet er galt, og en vedligeholdelse er i gang | **Vedligeholdelse er i gang** |
| Monitorer kører, og intet er åbent | **Alle systemer er i drift** |
| Projektet har ingen monitorer endnu | **Der overvåges ikke noget endnu** |

Ved siden af siger Hjem, hvornår den sidst læste projektet, og **Opdater** læser det igen. Hjem følger også med, når det, den tæller, ændrer sig: når en hændelse, en advarsel, en monitor, en vedligeholdelseshændelse eller et SLO oprettes, ændres eller slettes, følger linjen, tallene, **Kræver opmærksomhed** og **Kommende vedligeholdelse** med, uden at du skal genindlæse: inden for få sekunder efter en ændring og højst et halvt minut bagefter, mens ændringerne bliver ved med at komme. Hvor mange monitorer og SLO'er projektet har, følger med inden for fem minutter, og med det samme for den første. Når du vender tilbage til en fane med Hjem efter et minut eller mere, opdaterer den sig selv.

Så længe intet overvåges endnu, slutter linjen med knappen **Opret din første monitor**, som åbner den guidede opsætning **Vide, når mit website eller API er nede**, medmindre tjeklisten under den allerede tilbyder det trin. Kun personer, der har lov til at oprette monitorer, ser den.

### De fem tal

Ved siden af overskriften tæller hvert tal noget og åbner listen bag det i det produkt, den hører til. Et tal over nul har en farve, og et nul er gråt.

| Tal | Hvad det tæller | Åbner |
| --- | --- | --- |
| **Aktive hændelser** | Hændelser, der ikke er løst | **Hændelser → Aktive hændelser** |
| **Aktive advarsler** | Advarsler, der ikke er løst | **Advarsler → Aktive advarsler** |
| **Ikke-operationelle monitorer** | Monitorer, hvis status ikke er en driftsstatus. Arkiverede monitorer, og monitorer med overvågning slået fra, tæller ikke med. | **Monitorer → Ikke operationel** |
| **Igangværende vedligeholdelse** | Vedligeholdelseshændelser, der er i gang | **Planlagt vedligeholdelse → Igangværende vedligeholdelseshændelser** |
| **SLO'er i fare** | Aktive SLO'er, der er i fare eller har brugt deres fejlbudget op | **SLOs** |

Så længe en SLO er i fare, åbner **SLO'er i fare** listen **SLOs** filtreret til netop dem. Et projekt uden monitorer ser **Ingen monitorer endnu**, og et uden SLO'er ser **Ingen SLO'er endnu**: et tomt projekt er ikke det samme som et sundt. De to åbner så listerne **Monitorer** og **SLOs**, hvor du opretter en.

### Filtrer Hjem efter ejer

Når flere teams deler et projekt, begrænser chippen **Ejer** over overskriften Hjem til arbejdet for de personer og teams, du vælger. Det er den samme chip som på listerne over hændelser, advarsler, monitorer, planlagt vedligeholdelse og SLO'er, og den virker på samme måde: det, som en af dem ejer, det, som ingen af dem ejer, det, som ingen ejer, eller det, som nogen ejer. Ejerskab er direkte: et teams poster er dem, teamet ejer, ikke dem, som kun dets medlemmer ejer. **Mig** og **Mine teams** står øverst i den, som på hver liste: vælg **Mine teams** for at se det, som de teams, du er medlem af, ejer. Et link beholder dem, som de er, så den, der åbner det, ser sit eget.

Så længe Hjem er filtreret, tæller overskriften, de fem tal, **Kræver opmærksomhed** og **Kommende vedligeholdelse** kun det, der matcher, og linjen under overskriften siger det. De opdateres stadig, når noget ændrer sig, også når nogen tilføjer en ejer til en hændelse eller advarsel eller fjerner en. Hvert tal og **Vis alle** åbner sin liste med den samme chip **Ejer**, så listen viser det, Hjem talte. Når intet åbent matcher, står der i overskriften **Intet åbent matcher ejerfilteret**. **Dit projekt** og **Udforsk OneUptime** viser stadig hele projektet, ligesom antallet af monitorer og SLO'er, der skelner et tomt projekt fra et sundt. Sikkerhedssager, playbook-kørsler, dataproblemer, undtagelser og AI-indsigter har ingen ejere, så **Kræver opmærksomhed** udelader dem, så længe Hjem er filtreret, og **Opsætning** også. Filteret viser dig aldrig mere, end du kunne se før: en privat hændelse vises stadig kun for de personer, der må se den.

Filteret gemmes i sidens adresse: gem et filtreret Hjem som bogmærke, del det, eller åbn en liste derfra og gå tilbage, og Hjem er stadig filtreret. Hjem husker det også for dig: det er stadig sat, næste gang du åbner Hjem. **Ryd alt** viser hele projektet igen. Chippen tilbydes til personer, der må se, hvem der ejer hændelser, advarsler, monitorer, planlagt vedligeholdelse og SLO'er. For alle andre har Hjem ingen chip, og et link til et filtreret Hjem viser hele projektet.

### Velkomsttjeklisten

Første gang en Projektejer eller Projektadministrator åbner Hjem i et nyt projekt, hilser kortet på dem med fornavn og spørger **Hvad vil du gøre først?** Vælg et eller flere mål, fx **Vide, når mit website eller API er nede**, og klik på **Fortsæt**: tjeklisten indeholder så de trin, som målene kræver. Mens du vælger, fortæller den, hvor mange trin det er, og cirka hvor lang tid de tager. **Jeg kigger bare** fører dig i stedet direkte til resten af Hjem og efterlader en linje, så du kan vise tjeklisten igen. For at svare igen senere skal du klikke på **Skift** i tjeklisten. Et projekt, der allerede bruger monitorer, telemetri eller vagter, bliver ikke spurgt.

Hvert trin krydser sig selv af, når tingen virker, ikke når en post findes, og alle, der sætter projektet op, ser den samme liste på alle enheder:

| Trin | Gennemført, når | Åbner |
| --- | --- | --- |
| **Importér fra dit nuværende værktøj** | En import fra et andet værktøj er gennemført. | **Importér fra et andet værktøj** |
| **Opret din første monitor** | Den første kontrol kommer ind. | Den guidede opsætning **Vide, når mit website eller API er nede**, eller listen **Monitorer** for den, der ikke må oprette monitorer. |
| **Forbind en server eller en klynge** | De første metrikker kommer ind. | Den guidede opsætning **Forbind dine servere, Kubernetes eller cloud** |
| **Send dine første logs, metrikker eller traces** | Projektets første logs, metrikker, traces, undtagelser eller profiler kommer ind. | Den guidede opsætning **Send protokoller, metrikker og spor, og få derefter advarsler** |
| **Opsæt en vagtpolitik** | En testalarm bliver kvitteret, en alarm når nogen, eller en vagtregel eller en monitor kører en politik, der kan nå nogen. | Den guidede opsætning **Tilkalde den rette person, når noget går ned** |
| **Udgiv en statusside** | En statusside viser en monitor. | Den guidede opsætning **Udgiv en statusside**, eller listen **Statussider** for den, der ikke må oprette statussider. |
| **Inviter dit team** | Nogen accepterer din invitation. | **Brugere** |

Det trin, du skal tage først, er markeret med **Næste trin**. På OneUptime Clouds Free-abonnement, der har én person, siger **Inviter dit team**, at det kræver Growth-abonnementet, og åbner **Fakturering**. På en selvhostet server, der endnu ikke er sat op, ser dens administratorer i stedet serverens eget kort over tjeklisten med **Afslut opsætningen**, som åbner administrationsdashboardet.

Hvert trin fortæller, cirka hvor lang tid det tager, tjeklisten, cirka hvor meget tid der er tilbage, og det næste trin har sin egen knap **Start**.

Et trin, hvis post findes, men endnu ikke virker, siger under sig hvorfor med ordene fra **Opsætningens tilstand**: en statusside, der ikke viser nogen monitor, en monitor, som intet tjekker, en vagtpolitik, som intet kører, eller som ikke når nogen, en invitation, som ingen har accepteret. Trinnet åbner så den side, der løser det, og når det er det næste, nævner dets knap løsningen, fx **Tilføj monitorer**.

Når **Opsæt en vagtpolitik** er krydset af, og så længe kun e-mail kan tilkalde dig, bliver **Få kald via SMS eller telefonopkald** stående under det: Linket åbner den guidede opsætning **Tilkalde den rette person, når noget går ned**, så du kan tilføje din telefon eller mobilappen. Kun personer, der må oprette vagtpolitikker, ser det.

En guidet opsætning klarer hele opgaven på én side, et trin ad gangen, og slutter med, hvad den har sat op, og hvad du kan gøre bagefter. Søg efter dens navn for at åbne den igen senere.

Ved siden af sine trin viser en guidet opsætning, hvad den sætter op, sat flueben ved efterhånden, og fortæller, cirka hvor lang tid den tager.

Under trinene åbner en linje **Sådan virker OneUptime**: alt, hvad OneUptime gør, og hvordan det hænger sammen.

```mermaid title="Hvornår velkomsttjeklisten vises"
flowchart TB
    open["Hjem åbner"] --> answered{"Mål valgt<br/>eller sprunget over?"}
    answered -->|"Nej"| question["Hvad vil du<br/>gøre først?"]
    answered -->|"Ja"| hidden{"Skjult<br/>af dig?"}
    hidden -->|"Ja"| line["En linje til at<br/>vise den igen"]
    hidden -->|"Nej"| done{"Alle trin<br/>færdige?"}
    done -->|"Ja"| gone["Mere at sætte op,<br/>så længe noget er tilbage"]
    done -->|"Nej"| shown["Tjeklisten med<br/>de resterende trin"]
```

Tjeklisten forsvinder for alle, når hvert trin er færdigt. For at skjule den før, skal du klikke på **Skjul**: den er så kun skjult for dig, på alle enheder, og en linje bliver stående med **Vis den** og **Sådan virker OneUptime**. Folk, der er inviteret til projektet som medlemmer, ser ikke tjeklisten. **Sådan virker OneUptime** er stadig ét klik væk i alle projekter: åbn det fra **Hjælp** eller med knappen ved siden af **Udforsk OneUptime**.

Når tjeklisten er gennemført, tager **Mere at sætte op** dens plads under overskriften som et kort blandt de andre: de grundlæggende trin, dine mål ikke bragte med, fx en statusside og dit team, hvert indtil det virker, med **Få kald via SMS eller telefonopkald** først, så længe kun e-mail kan tilkalde dig. Dens **Skjul** skjuler den for dig uden at efterlade en linje.

**Sådan virker OneUptime** åbner med **Sådan hænger det sammen**: de fire trin, et problem går igennem, **Opdage**, **Reagere**, **Kommunikere** og **Forbedre**, hver med de produkter, der klarer det. Derefter kommer kategorierne i menuen **Produkter**, hver med sine produkter og hvad hvert produkt er til: vælg en, eller gå videre med piletasterne eller **Næste**. Klik på et produkt for at åbne det. Produkter, som dit projekt skjuler, er udeladt.

### Kræver opmærksomhed

**Kræver opmærksomhed** viser ved navn det, tallene tæller: de åbne hændelser, de åbne advarsler, de monitorer, der ikke er i drift, SLO'erne i fare og de igangværende vedligeholdelser, det mest presserende først. For de produkter, dit projekt bruger, viser den også de åbne sikkerhedssager, de playbook-kørsler, der venter på godkendelse, de åbne problemer med datasikkerhed og dataobservabilitet, de uløste undtagelser og de nye AI-indsigter. Hver række viser sin alvor eller status, siger, hvornår en hændelse eller advarsel begyndte, og hvornår vedligeholdelsen slutter, og åbner posten. Hver slags viser op til fem, med **Vis alle** for resten, som åbner den samme liste som dens tal. Når intet er åbent, står der **Intet kræver din opmærksomhed**.

Blandt hændelser og advarsler står det, som ingen har bekræftet endnu, først og med fed, ligesom en ulæst mail. Så snart nogen tager sig af det, bliver rækken afdæmpet. Rækkerne for hændelser, advarsler, monitorer, SLO'er og vedligeholdelse siger også, hvem der ejer dem, eller **Ingen ejer**. **Til dig** markerer det, du skal se på: du eller et af dine teams ejer det, du har en rolle i det, eller du har vagt for en vagtpolitik, det alarmerer.

### Opsætningens tilstand

Når noget i projektets opsætning ville forhindre, at folk får besked, slutter **Kræver opmærksomhed** med **Opsætning**: hvor mange ting der bør ses på. Den åbner **Opsætningens tilstand**, som begynder med én linje i farven på det alvorligste fund: hvor mange problemer der ville forhindre, at folk får besked, hvor mange ting der er værd at rette, eller **Intet at rette**. Under den viser siden, hvad der er sat forkert op, det værste først, under **Tilkald når ikke frem**, **Værd at rette** og **Forslag**: en monitor, der ikke tilkalder nogen, en vagtpolitik, som intet kører, en person, der ikke kan tilkaldes, SMS slået fra, en vagttidsplan uden nogen på vagt, en statusside, der ikke viser nogen monitor, et brugerdefineret domæne, hvis SSL-certifikat ikke kunne udstedes, en indtagelsesnøgle, som der aldrig er kommet data ind med. Hvert fund siger med én sætning, hvad der er galt, med navnene på jeres monitorer, politikker og personer med fed skrift, de monitorer eller politikker, fundet rammer, efter **Berører**, og lige under det knappen, der åbner rettelsen. To kan rettes lige der, når en dialog har sagt præcis, hvad der ændres: **Slå SMS til** (eller telefonopkald, WhatsApp eller Telegram) for dem, der må slå det til, og **Opret vagtregel**, som tilkalder den vagtpolitik, du vælger, for en monitor, der ikke tilkaldte nogen. En monitors fund er de brud, som dens kort **Når den går ned** nævner, og en vagtpolitik, som intet kører, eller et brugerdefineret domæne, der ikke åbner sin statusside, siger det også øverst på politikkens eller statussidens egen side. Hver ejer, som e-mailen om oprettelsen ifølge kortet aldrig når, er også et fund, der er værd at rette, med den samme side til at rette det. Et projekts egen Twilio-konfiguration eller mailserver, hvis beskeder fejler, er et fund om, at tilkald ikke når frem, med siden hvornår den fejler og, for Projektejere og Projektadministratorer, hvad Twilio eller mailserveren svarede, under **Detaljer**: **Åbn Twilio-konfiguration** eller **Åbn brugerdefinerede SMTP-konfigurationer** åbner dens tabel. En Slack- eller Microsoft Teams-forbindelse, der afviser OneUptimes opslag, f.eks. en app, der er afinstalleret fra Slack, er et fund om, at tilkald ikke når frem, og en notifikationsregel, hvis kanal afviser dens opslag, f.eks. en arkiveret kanal, er værd at rette: hver siger, siden hvornår, og, for dem, der må læse forbindelsen eller reglen, hvad Slack eller Microsoft Teams svarede, under **Detaljer**. **Forbind igen** åbner arbejdsområdets side, og **Åbn notifikationsregler** projektets notifikationsregler. En vært, Kubernetes-klynge eller Docker-vært, der rapporterer til OneUptime, uden at nogen monitor advarer om den, er et forslag for sig: **Tilføj monitorer** åbner dens **Anbefalinger**, hvor de anbefalede monitorer oprettes for den, eller for alle af dens slags på én gang. Et fund, som jeres team bevidst lader være, kan afvises med en begrundelse, for alle, og gendannes fra **Afvist**. Søg finder siden som **Opsætningens tilstand**, og Spørg AI svarer på "er min opsætning i orden?" ud fra den.

### Dit projekt

**Dit projekt** tæller projektets **Monitorer**, **Statussider**, **Vagtpolitikker**, **SLOs**, **Tjenester**, **Dashboards** og **Arbejdsgange**, uden de arkiverede. Hver række åbner sin liste. En slags, som projektet ikke har nogen af, viser **Konfigurer** i stedet for et tal.

**Kommende vedligeholdelse** viser de næste tre planlagte vedligeholdelsesvinduer, det tidligste først. Den udelades, når intet er planlagt.

### Udforsk OneUptime

**Udforsk OneUptime** viser produkterne i menuen **Produkter** én kategori ad gangen, begyndende med det grundlæggende. Hvert produkt siger, hvad det er til, og åbnes, når du klikker på det. De produkter, dit projekt skjuler, ligger under den sidste fane, **Flere produkter**, med en note om, at de stadig virker.

## Find rundt

Alt i OneUptime ligger under **Produkter** i topbjælken. Menuen viser sine grupper som rækkerne i én liste og åbner altid med den første af dem, det grundlæggende, foldet ud: Monitorer, Hændelser, Advarsler, Vagt, Statussider, Planlagt vedligeholdelse og SLOs. Hver anden gruppe (Observabilitet, Sikkerhed, AI og kode, Ressourcer, Infrastruktur, Cloud, Dashboards og automatisering og Indstillinger) er foldet sammen til en række i den samme liste. Hver række nævner gruppens produkter og siger, hvor mange der er. Klik på en række for at folde den ud eller sammen, eller gå til den med piletasterne og tryk på **Enter**.

- **Søgning finder alt.** Skriv i menuens søgefelt for at finde ethvert produkt på navn, på hvad det gør, eller på et velkendt ord som `k8s` eller `RUM`. Søgningen kigger også i de sammenfoldede grupper.
- **Du starter, hvor du er.** Gruppen for den side, du er på, folder sig selv ud, og de produkter, du har åbnet for nylig, står øverst.
- **Dine valg bliver.** Menuen husker i din browser, hvilke af de andre grupper du har foldet ud eller sammen. Det grundlæggende er foldet ud igen, hver gang du åbner menuen, også selvom du foldede det sammen.
- **På en telefon** viser menuknappen produkterne på samme måde: det grundlæggende foldet ud øverst og hver anden gruppe som én række, der åbner med et tryk.
- **Produkter, projektet ikke bruger.** En Projektejer eller Projektadministrator kan skjule dem under **Projektindstillinger → Grundlæggende → Produkter**. Et skjult produkt flytter ned under **Flere produkter**, menuens sidste række: Søgning finder det stadig, dets sider virker fortsat, og dets data bliver ved med at komme. Når et af dem begynder at modtage data, siger Hjem det til dem, der kan vise det igen.
- **Fastgør.** Hold et produkt i den øverste bjælke ved siden af **Hjem** og **Produkter**: tryk på nålen på dets kort i menuen, eller på **Fastgør** ved siden af dets sides titel. Du kan fastgøre fem, og de følger dig til alle browsere. På en telefon kommer dine fastgjorte produkter først i menuen.
- **Hvad der er i brug.** I hver gruppe undtagen det grundlæggende og indstillingerne kommer de produkter, dit projekt bruger, først, og et, du endnu ikke har sat op, siger **Ikke sat op**. I OneUptime Cloud nævner et produkt, som dit abonnement ikke omfatter, det abonnement, der omfatter det.

### Bjælkerne øverst

To bjælker løber hen over toppen af hver side.

| Hvor | Hvad der er |
| --- | --- |
| Øverst til venstre | Projektvælgeren: skift til et andet af dine projekter, eller opret et nyt. |
| Øverst til højre | **Søg** og **Spørg AI**, **På vagt**, mens du har vagt, notifikationsklokken med [det, der venter på dig](#hvad-klokken-tæller), **Hjælp**, og dit billede, som åbner menuen for din [konto](/docs/introduction/your-account). |
| Under dem | **Hjem** og **Produkter** til venstre, **Brugerindstillinger** til højre: hvordan OneUptime kontakter dig i dette projekt. |

**Hjælp** starter med det, der hjælper dig med at lære: **Hurtigstart**, **Sådan virker OneUptime**, **Ordliste** og denne dokumentation (**Dokumentation**). Under dem ligger listen **Tastaturgenveje** og support via e-mail og på Slack. På en tablet eller i et smalt vindue er **Spørg AI** udeladt for at spare plads: den findes blandt handlingerne i **Søg**. På en telefon flytter **Søg** og **Hjælp** øverst i menuknappens liste, **Hjælp** lige under **Søg**; klokken og dit billede bliver.

Et ord med en prikket linje under, som **Sonder** i formularen til en ny monitor, fortæller, hvad det betyder, når du peger på det, tabber til det eller trykker på det. Dets **Læs mere** åbner ordet i [Ordliste](/docs/introduction/glossary).

### Hvad klokken tæller

Klokken tæller de hændelser, advarsler og episoder, som ingen har bekræftet endnu, i alle de projekter, du hører til, og skiller dine fra alle andres.

| På klokken | Hvad det betyder |
| --- | --- |
| Et rødt tal | Så mange venter på dig: Du eller et af dine teams ejer dem eller den episode, de er i, du har en [hændelsesrolle](/docs/incidents/settings#hændelsesroller) på dem, eller du har vagt i en vagtpolitik, de tilkalder. En, som ingen ejer, og som ikke tilkalder nogen, venter på alle, så den er også med i dit tal. |
| En prik | Intet venter på dig, men andre har noget at bekræfte, eller et produkt, du bruger, har noget åbent. |
| Ingenting | Der er ikke mere at bekræfte. |

Tryk på klokken for at se, hvad der ligger bag tallet: **Venter på dig**, derefter **Venter på andre**. Hver linje åbner listen over præcis det, den talte, på tværs af dine projekter: **Aktive hændelser**, **Aktive advarsler** eller listen over deres episoder. Der er **Alle**, **Ikke bekræftet**, **Venter på dig** og **Venter på andre** ét klik fra hinanden. Det, nogen bekræfter, forlader klokken inden for sekunder og bliver på sin liste, til det er løst.

Klokken har også dine ventende invitationer og, under **I dette projekt**, det, der står åbent i de produkter, du bruger, som uløste undtagelser. Intet af det er med i det røde tal.

### Sider og lister

Over hver sides titel viser et spor som *Projekt › Docker › Indstillinger › Ejerregler*, hvor siden ligger. Hvert trin før det sidste åbner sin side.

- **Lister holder sig selv opdaterede.** Når en hændelse, en advarsel, en monitor eller en vedligeholdelseshændelse oprettes, ændres eller slettes et sted, viser listerne over hændelser, advarsler, episoder, monitorer og vedligeholdelseshændelser det inden for få sekunder, uden at du skal genindlæse, og det samme gør tallene ved siden af dem i sidemenuerne. Klokkens tal og listerne **Aktive hændelser**, **Aktive advarsler**, **Aktive hændelsesepisoder** og **Aktive advarselsepisoder** følger alle de projekter, du er med i, ikke kun det, der er åbent. Mens du er midt i noget på en liste, for eksempel med rækker markeret eller en dialog åben, venter den og indhenter det, når du er færdig.
- **På en telefon foldes filterchipsene væk** bag **Filter**, så listen starter længere oppe. De chips, du har sat, bliver i syne sammen med **Ryd alt**. Tryk på **Filter** for at se alle chips, og igen for at folde dem væk.
- **Lister husker dine filtre.** Hjem og listerne over hændelser, advarsler, deres episoder, monitorer, vagtpolitikker, vagtplaner og indgående opkaldspolitikker åbner med de filtre, du sidst satte på dem, hvert projekt med sine egne. Chipsene viser, hvad der er sat, og **Ryd alt** rydder det også til næste gang. Et link, der sætter sine egne filtre, viser dem og lader dine være, som de var. De gemmes i denne browser, indtil du logger ud. En søgning huskes ikke.
- **Mig** og **Mine teams** står øverst i filteret **Ejer** på hver liste med ejere, som hændelser, advarsler, monitorer og vagtpolitikker: **Mig** finder det, du ejer, og **Mine teams** det, som de teams, du er medlem af, ejer. Et link eller en gemt visning beholder dem, som de er, så den, der åbner det, ser sit eget, og **Mine teams** følger dig, når du kommer med i og forlader teams. Så længe du ikke er med i noget team, tilbydes **Mine teams** ikke.
- **Kolonner**, i menuen **⋯** på en liste, vælger, hvilke kolonner listen viser og i hvilken rækkefølge, og husker dem for dig i denne browser. En Projektejer eller en Projektadministrator kan også sætte flueben ved **Vis disse kolonner for alle i dette projekt** der: alle, der ikke har valgt deres egne kolonner til listen, ser dem, og **Nulstil til projektets standard** sætter dine egne tilbage til dem.
- **Kompakte rækker**, i samme menu, gør rækkerne i alle lister lavere, så en lang liste viser omkring en femtedel flere af dem. Valget huskes i denne browser.
- **Oprettet af** og **Oprettet** siger, hvem der har oprettet hver post på en liste, og hvornår. De er to kolonner mere under **Kolonner**, slået fra, indtil du slår dem til, på hver liste over ting, som folk opretter, som monitorer, statussider og arbejdsgange. **Oprettet af** nævner personen, API-nøglen eller arbejdsgangen, eller **OneUptime** for det, som OneUptime selv har tilføjet. En liste med knappen **Filter** kan også filtreres efter **Oprettet af**, selv efter en, der har forladt projektet.
- **På en telefon, eller i et kort, der er for smalt til sine rækker, vises en liste som kort, ét pr. række.** Båndet over dem siger, hvilken rækkefølge de står i, for eksempel **Sorteret efter Navn**: tryk på det for at vælge den kolonne, der sorteres efter, og **Stigende** eller **Faldende**.
- **En hændelses sider starter med dens nummer.** Overskriften, dens trin i sporet og browserfanen viser `INC-42 Checkout is down`, og det gør de dialoger, der nævner den, også, så hændelser med samme titel kan kendes fra hinanden. Advarsler, vedligeholdelseshændelser og episoder gør det samme.

## Søg efter en side, en indstilling eller en handling

Tryk på **Cmd+K** (Mac) eller **Ctrl+K** (Windows og Linux), eller klik på søgeikonet i topbjælken, og begynd at skrive. Søgningen finder:

- **Hver side i menuerne**, under det navn, menuen giver den: API-nøgler, Slet projekt, Vagtplaner, Hændelsesalvor, dine egne Notifikationsmetoder. Hvert resultat siger, hvor det ligger, for eksempel *Projektindstillinger › Avanceret*, så sider med samme navn (Brugerdefinerede felter under Hændelser, Advarsler og Monitorer) er lette at skelne.
- **Indstillingerne på en side**, under det navn, deres kort eller kontakt viser: *Kræv SSO for at logge ind* finder SSO, og *Brugerdefinerede SMTP-konfigurationer* finder Notifikationskanaler. Skriv navnet på engelsk eller på dit eget sprog.
- **Handlinger**, efter hvad du vil gøre: Erklær hændelse, Opret monitor eller Delete Project, som åbner Farezone. Opret statusside, Opret vagtpolitik, Opret vagtplan, Opret dashboard, Opret arbejdsgang og Inviter bruger åbner formularen på deres liste. En handling, der ændrer noget, tilbydes kun til dem, der må udføre den.
- **Dine monitorer, hændelser, advarsler, statussider og vagtpolitikker**, efter navn, og hændelser og advarsler også efter nummer, for eksempel `INC-42`. Hvert resultat for en hændelse eller advarsel starter med dens nummer, så to med samme titel kan kendes fra hinanden.
- **Personerne i dit projekt**, efter navn eller e-mail, under Brugere: hver åbner personens side. Du finder de personer, som siden Brugere viser dig.
- **En posts egne sider**: på en statusside åbner *sso* dens side Single sign-on. Alle andre steder tilføjer du postens navn eller dens type: *status page sso*, eller *acme subscribers* for abonnenterne på en statusside, der hedder Acme. Kun poster, du kan se, bliver tilbudt, og en side, der har skiftet navn, findes stadig under sit gamle navn, fx *advanced settings*.
- **Dokumentationen**, i en gruppe *Dokumentation* under alt det andet: de sider og afsnit, hvis ord passer til det, du skriver, på dit sprog, også med en tastefejl. Hver åbner i en ny fane, så du beholder din plads.

Søgningen læser det, du skriver, som du mener det:

- Store og små bogstaver, accenter, mellemrum og bindestreger er ligegyldige: *on-call*, *on call* og *oncall* finder de samme sider, og ordene kan stå i vilkårlig rækkefølge.
- Den kender andre ord for mange sider, på engelsk: *pager* eller *escalation* for Vagtpolitikker, *rota* for Vagtplaner, *2fa* for tofaktorgodkendelse, *remove project* for Slet projekt.
- Tilføj produktets navn for at indsnævre en søgning: *incident custom fields* finder siden Brugerdefinerede felter under Hændelser.
- En lille tastefejl, som *incidnet*, finder stadig det, du mente, når intet passer præcist.

Med et tomt søgefelt viser søgningen de sider, du har åbnet for nylig, handlingerne og produkterne.

## Tastaturgenveje

Tryk på `?` hvor som helst i dashboardet for at se alle genveje, eller åbn **Hjælp** og vælg **Tastaturgenveje**. På en Mac er `Mod` Command-tasten; på Windows og Linux er det Ctrl.

| Taster | Hvad de gør |
| --- | --- |
| `Mod` + `K` | Åbn kommandopaletten: søg efter enhver side, indstilling eller handling. |
| `Mod` + `I` | Spørg AI om det, du kigger på. |
| `/` | Søg i listen på denne side. |
| `?` | Vis tastaturgenvejene. |
| `Esc` | Luk en dialog eller et panel. |

### Gå til et produkt

Tryk på `g` og derefter et bogstav for at gå direkte til et produkt. Tryk bogstavet inden for 1,5 sekund efter `g`.

| Taster | Går til |
| --- | --- |
| `g` derefter `h` | Hjem |
| `g` derefter `m` | Monitorer |
| `g` derefter `i` | Hændelser |
| `g` derefter `a` | Advarsler |
| `g` derefter `o` | Vagt |
| `g` derefter `s` | Statussider |
| `g` derefter `e` | Planlagt vedligeholdelse |
| `g` derefter `d` | Dashboards |
| `g` derefter `l` | Protokoller |
| `g` derefter `t` | Spor |
| `g` derefter `p` | Projektindstillinger |

Genvejene står ikke i vejen. `?`, `/` og `g` gør intet, mens du skriver i et felt, og intet navigerer væk, mens en dialog er åben, så et forkert tastetryk ikke kan koste dig en halvt udfyldt formular. Ethvert andet produkt er én søgning væk med `Mod` + `K`.

### På en hændelse, en advarsel eller en episode

Disse taster virker på siden for en hændelse, en advarsel eller en af deres episoder. De gør det samme som knapperne i dens hoved og spørger, før de ændrer noget.

| Taster | Hvad de gør |
| --- | --- |
| `a` | Bekræft den. |
| `n` | Flyt den til den næste tilstand. |
| `r` | Løs den. |
| `u` | Udgiv en opdatering. |

## Næste trin

:::cards
- [Hurtigstart](/docs/introduction/quickstart): Gå velkomsttjeklisten igennem, trin for trin.
- [Din konto](/docs/introduction/your-account): Din profil, sikkerheden ved dit login, sprog og tema.
- [Spørg AI](/docs/ai/ask-ai): Hvad Ask AI kan svare på og gøre for dig.
- [Grundbegreber](/docs/introduction/core-concepts): Hvad monitorer, hændelser, advarsler og vagter er.
:::
