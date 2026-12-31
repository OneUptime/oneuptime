# Parathed og rapporter

Parathed besvarer et spørgsmål, før en hændelse gør det: hvis noget gik i gang lige nu, ville alle, dine vagtpolitikker tilkalder, så faktisk blive nået? Siden viser hver modtager i projektet, siger, hvem der er klar, og hvem der ikke er, og lader dig minde folk om at gøre deres opsætning færdig. Rapporten **Brugerens vagttid** viser derefter, hvor længe hver person havde vagt.

:::cards
- [Sådan fastlægges en status](#sådan-fastlægges-en-status): Klar, Kræver opsætning eller Utilgængelig, og hvorfor.
- [Siden Parathed](#siden-parathed): Hver modtager i projektet, i én liste.
- [Mind folk om at gøre opsætningen færdig](#mind-folk-om-at-gøre-opsætningen-færdig): En e-mail, der nævner, hvad der mangler.
- [Anvend standardrækkefølgen](#anvend-standardrækkefølgen): Projektets standardrækkefølge, for de personer, du vælger.
- [Brugerens vagttid](#brugerens-vagttid): Hvor længe hver person havde vagt.
:::

## Sådan fastlægges en status

```mermaid title="Sådan fastlægges en modtagers status"
flowchart TB
    who["En person, en politik<br/>kan tilkalde"] --> member{"Medlem af<br/>projektet?"}
    member -->|"Nej"| unreachable["Utilgængelig"]
    member -->|"Ja"| usable{"En bekræftet metode<br/>på en aktiv kanal?"}
    usable -->|"Nej"| unreachable
    usable -->|"Ja"| delivered{"Blev de seneste tilkald<br/>leveret?"}
    delivered -->|"Ikke på nogen metode"| unreachable
    delivered -->|"Ikke på én metode"| setup
    delivered -->|"Ja"| rules{"En virkende regel for<br/>hver alvorlighed?"}
    rules -->|"Nej"| setup["Kræver opsætning"]
    rules -->|"Ja"| ready["Klar"]
```

En modtager er enhver, en vagtpolitik kan tilkalde: en person, der er nævnt i en eskaleringsregel, et medlem af et team, som en regel tilkalder, en person i et lag i en vagtplan, som en regel tilkalder, og den, der dækker i en brugertilsidesættelse, som ikke er slut. En vagtplan, som ingen politik tilkalder, tilføjer ingen.

| Status | Hvad den betyder |
| --- | --- |
| **Klar** | Personen har en bekræftet metode på en kanal, projektet har slået til, og en virkende regel for hver alvorlighed, på hver fane i sit »Sådan når man mig«. |
| **Kræver opsætning** | Personen kan nås, men nogle alvorligheder har ingen virkende regel, eller de seneste tilkald, der blev sendt til en af personens metoder, blev ikke leveret. Rækken tæller hullerne eller siger **Ikke leveret**. |
| **Utilgængelig** | Intet når personen: ingen bekræftet metode, hver bekræftet metode er på en kanal, projektet har slået fra, eller dens seneste tilkald blev ikke leveret, eller personen er ikke medlem af projektet. |

Et hul er en alvorlighed uden regel, på fanen for hændelser, hændelsesepisoder, advarsler eller advarselsepisoder. En alvorlighed er også et hul, så længe ingen af dens regler kan tilkalde personen: hver af dem går gennem en kanal, der er slået fra, eller til en enhed, der ikke længere modtager notifikationer. **Dækning** på personens række nævner da kanalen og siger, hvem der kan slå den til. En sådan regel ved siden af en, der virker, er ikke et hul. En regel, der bevidst slår en alvorlighed fra, er ikke et hul. Et tilkald, der rammer et hul, når alligevel personen på de bekræftede metoder, medmindre projektet har slået den mulighed fra: se [Når ingen regel passer](/docs/notifications/index#når-ingen-regel-passer).

Parathed ser også på, hvad der blev af de seneste tilkald, der blev sendt til hvert SMS- og WhatsApp-nummer. Når de seneste 3 inden for de sidste 30 dage alle fejlede af en årsag, der ligger hos nummeret, f.eks. Twilio-fejl 30003 (telefonen er slukket eller uden for rækkevidde), 30005 (nummeret er ukendt) eller 21610 (personen svarede STOP), tæller det nummer ikke længere som en måde at nå personen på. **Dækning** i personens række markerer det **Ikke leveret** og siger hvorfor, med fejlkoden. Der sendes stadig tilkald til det, og det næste, der bliver leveret, får det til at tælle igen. En fejl, der ikke ligger hos nummeret, f.eks. en i din Twilio-konto, tæller ikke. Opkald og push-notifikationer bedømmes ikke på denne måde.

E-mailadresser bedømmes på samme måde, ud fra de e-mails, der blev afvist. Når de seneste 3, der blev sendt til en adresse inden for de sidste 30 dage, alle blev afvist af en årsag, der ligger hos adressen, f.eks. SMTP-fejl 550 5.1.1 (postkassen findes ikke) eller 550 5.2.1 (postkassen er deaktiveret), tæller den adresse ikke længere som en måde at nå personen på, og **Dækning** markerer den **Ikke leveret**, med fejlkoden. Der sendes stadig tilkald til den, og det næste, der ikke bliver afvist, får den til at tælle igen. En afvisning af en anden årsag, f.eks. en e-mail, der blev afvist som spam, tæller ikke. Kun serverens egen mailtjeneste melder afvisninger, når den er sat op til det: se [Læs afvisninger og spamklager](/docs/emails/email-providers#læs-afvisninger-og-spamklager). Der kommer aldrig melding om en e-mail, der er sendt gennem et projekts egen SMTP-server, så den tæller som leveret.

Når projektet beder alle på vagt om en telefonmetode, under **Telefon for folk på vagt**, bliver en modtager uden et bekræftet nummer til sms, telefonopkald eller WhatsApp også markeret med **Ingen telefonmetode**, uanset status, og Opsætningens tilstand nævner vedkommende. Ingen bliver låst ude: et tilkald når dem stadig på de metoder, de har.

Hvor en selvhostet server sender tilkald til et nummer til sms eller opkald, som en administrator har tilføjet, før det er bekræftet, tæller Parathed nummeret som en bekræftet metode, og det gør **Anvend standardrækkefølge** også: se [Bekræft teammedlemmers telefonnumre](/docs/self-hosted/twilio-integration#5-bekræft-teammedlemmers-telefonnumre).

## Siden Parathed

Åbn **Vagt → Parathed**. Kortet **Vagtparathed** viser alle, som en vagtpolitik i projektet kan nå, med dem, der har brug for noget, først. Alle i projektet kan åbne det.

Over listen tæller felterne **Modtagere**, **Klar**, **Kræver opsætning** og **Utilgængelig**. Klik på **Klar**, **Kræver opsætning** eller **Utilgængelig** for kun at vise de modtagere, og klik igen for at vise alle.

| Kolonne | Hvad den viser |
| --- | --- |
| **Modtager** | Personen, med e-mailadresse. |
| **Status** | **Klar**, **Utilgængelig**, hvor mange huller personen har, eller **Ikke leveret**. |
| **Kanaler** | Et segment pr. kanal: udfyldt for en bekræftet metode, hult for en, der ikke er bekræftet endnu. |
| **Dækning** | Hvor mange alvorligheder der har en regel, på hver fane, ud af dem alle. |
| **Nås via** | Hvordan politikkerne når personen: hvert team, der tilkalder personen via en eskaleringsregel, med dets navn, eller **Direkte**, **Vagtplan** eller **Tilsidesættelse**. |

**Dækning** i en række viser personens notifikationsmetoder, hvorfor personen har sin status, og et gitter over hver alvorlighed med eller uden regel. Tragten filtrerer listen efter **Modtager**, **Status**, **Team** eller **Nås via**. Svaret kan være et minut gammelt: **Opdater** fastlægger det igen.

## Mind folk om at gøre opsætningen færdig

Kun personen selv kan tilføje og bekræfte sine notifikationsmetoder og regler, så løsningen er at bede dem om det.

:::steps
1. Sæt flueben ved de modtagere, du vil minde, på siden Parathed. En modtager, der er klar, mindes kun, når vedkommende er markeret med **Ingen telefonmetode**: der er intet andet at minde dem om.
2. Klik på **Send påmindelse om opsætning**. Bekræftelsen nævner alle, der er ved at få en e-mail.
3. Bekræft. Hver person får én e-mail, der nævner, hvad der mangler i deres egen opsætning, med et link til den side, hvor de retter det.
:::

Et banner viser derefter, hvor mange påmindelser der blev sendt, sprunget over eller mislykkedes, og hvorfor for hver, der ikke blev sendt. Ingen mindes mere end én gang på 24 timer, og én omgang minder højst 250 personer. At sende påmindelser kræver **Projektejer**, **Projektadministrator** eller **Vagtadministrator**, eller **Edit On-Call Policy** i en brugerdefineret rolle.

## Anvend standardrækkefølgen

Når projektet har en standardrækkefølge (se [Standardrækkefølgen](/docs/notifications/on-call-rules#standardrækkefølgen)), kan du give den til personer, der allerede har deres egne regler.

:::steps
1. Sæt flueben ved modtagerne på siden Parathed.
2. Klik på **Anvend standardrækkefølge**. Bekræftelsen viser rækkefølgen og nævner alle, den ændrer.
3. Bekræft. Hver persons regler for hver alvorlighed erstattes af rækkefølgen, på de metoder, de har bekræftet.
:::

En måde, som en person ikke har bekræftet, udelades, og de beholder deres egne trin i stedet; en person, der ikke har bekræftet nogen af rækkefølgens måder, forbliver som før. Et banner viser derefter for hver person, hvad der blev anvendt, eller hvorfor ikke, efter kanal: ingens numre eller adresser vises. Hver person, hvis regler ændredes, får én e-mail, og hver ændring står i projektets revisionslog. At anvende den kræver **Projektejer** eller **Projektadministrator**, eller **Edit User Notification Rules** i en brugerdefineret rolle.

## Parathed på andre sider

- På en politiks **Oversigt** viser **Modtagernes parathed** alle, den politik kan tilkalde, som kræver opmærksomhed, og **Kontrollér igen** læser det igen. Din egen række har en knap til den side, der retter det; en andens række åbner en e-mail til dem i dit eget mailprogram, med løsningen i.
- På en politiks **Eskaleringsregler** siger et niveau på sit kort, hvis ikke alle dets modtagere kan tilkaldes. Se [Eskaleringsoversigten](/docs/on-call/escalation-rules#eskaleringsoversigten).
- Under **Brugere** åbner du et medlem og derefter **Parathed** i sektionen **Vagt**: personens status, metoder og dækningsgitter.
- Til din egen opsætning guider **Brugerindstillinger → Opsætningstjekliste** dig igennem. Se [Opsætningstjeklisten](/docs/notifications/index#opsætningstjeklisten).
- Alle i en politik, hvis egen opsætning ikke er færdig, ser **Gør opsætningen af dine notifikationer færdig** i klokken øverst på hver side, som åbner deres opsætningstjekliste.

## Den ugentlige e-mail om parathed

Én gang om ugen tjekker OneUptime hvert projekt, der har en vagtpolitik. Er nogen i det **Utilgængelig** eller **Kræver opsætning**, får Projektejerne én e-mail, der viser dem i grupper, hvem der slet ikke kan tilkaldes, hvem der kan nås med huller, og hvem der kan nås, men hvis seneste tilkald til én metode ikke blev leveret, op til 20 navne i hver, med et link til siden Parathed.

En uge, hvor alle er klar, sender intet, så e-mailen betyder altid, at noget skal rettes. Når nogen slet ikke kan tilkaldes, starter emnet med `[Action Required]`.

## Brugerens vagttid

**Vagt → Rapporter → Brugerens vagttid** viser, hvor længe hver person havde vagt, over et tidsrum, du vælger: **Seneste måned** til at starte med.

| Kolonne | Hvad den viser |
| --- | --- |
| **Bruger** | Personen. |
| **Tid brugeren var på vagt** | Personens tid på vagt i tidsrummet, i timer og minutter. |

Tiden registreres, efterhånden som folk går på og af vagt: fra en vagtplan, som en regel tilkalder, giver dem en vagt, eller de føjes til en regel direkte eller via et team, indtil overdragelsen, eller indtil de tages af. Tid på vagt via to politikker på én gang tæller én gang, og tid, der stadig løber, tæller op til nu.

**Tidslinje for vagtplaner** og kalenderfeedsene viser tidligere vagter, som rotationen er sat op i dag. Denne rapport skrives, mens det sker, så brug den til retfærdig fordeling og vagtbetaling.

> [!NOTE]
> I OneUptime Cloud kræver rapporten abonnementet **Growth**, og tid, der sluttede for mere end 200 dage siden, slettes. En selvhostet installation beholder det hele.

## Fejlfinding

:::details Nogen kan ikke nås, men har et bekræftet telefonnummer
Personens metoder ligger måske alle på kanaler, projektet har slået fra: sms, opkald, WhatsApp og Telegram starter slået fra i et nyt projekt. Se [Slå en kanal til for dit projekt](/docs/notifications/notification-methods#slå-en-kanal-til-for-dit-projekt).

Eller de seneste tilkald, der blev sendt til nummeret, blev ikke leveret: **Dækning** i personens række siger det så, med fejlkoden. Nummeret kan have skiftet ejer, telefonen kan være slukket, eller personen kan have svaret STOP. Bed personen om at tjekke det under **Brugerindstillinger → Notifikationsmetoder** eller om at tilføje en anden metode. Det næste tilkald, der bliver leveret til det, får det til at tælle igen.
:::

:::details Nogen mangler på listen
Listen rummer kun folk, en vagtpolitik kan tilkalde. Et teammedlem, der ikke har accepteret sin invitation, en person i en vagtplan, som ingen politik tilkalder, og en, der dækker i en tilsidesættelse, der er slut, er udeladt.
:::

:::details Ejerne får aldrig den ugentlige e-mail
Den sendes kun i en uge, hvor nogen er **Utilgængelig** eller **Kræver opsætning**, og kun til Projektejere.
:::

## Næste trin

:::cards
- [Sådan når OneUptime dig](/docs/notifications/index): Metoderne, reglerne og reserveløsningen bag hver status.
- [Notifikationsmetoder](/docs/notifications/notification-methods): Tilføj og bekræft de måder, OneUptime når nogen på.
- [Sådan når man mig](/docs/notifications/on-call-rules): Luk hullerne, alvorlighed for alvorlighed.
:::
