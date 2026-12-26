# Skabeloner og tilbagevendende begivenheder

En skabelon for planlagt vedligeholdelse gemmer en begivenhed, du ofte planlægger: dens titel og beskrivelse, de monitorer, den sætter på pause, de statussider, den vises på, og hvem der får besked. Brug en til at udfylde formularen med ét klik, eller gør den tilbagevendende, så OneUptime planlægger begivenheden for dig hver uge, hver måned eller med et hvilket som helst interval, du vælger.

:::cards
- [Opret en skabelon](#opret-en-skabelon): Formularens trin, med et navn forrest og en tidsplan til sidst.
- [Brug en skabelon](#brug-en-skabelon): Udfyld en ny begivenhed ud fra den.
- [Tilbagevendende begivenheder](#tilbagevendende-begivenheder): Lad OneUptime planlægge begivenheden af sig selv.
- [Ændr eller stop en skabelon](#ændr-eller-stop-en-skabelon): Rediger den, sæt dens tidsplan på pause, eller slet den.
:::

## Sådan fungerer det

En skabelon er et udgangspunkt. En begivenhed, der er oprettet ud fra den, er en kopi med sine egne værdier: ændrer du skabelonen senere, ændres kun de begivenheder, der oprettes derefter.

```mermaid title="To måder, en skabelon bliver til en begivenhed på"
flowchart TB
    template["En skabelon i<br/>Vedligeholdelsesskabeloner"] --> byhand["Opret fra skabelon<br/>udfylder formularen"]
    template --> schedule["Tilbagevendende<br/>begivenhed slået til<br/>kontrolleres hvert minut"]
    byhand --> event["En ny begivenhed<br/>i Planlagt"]
    schedule --> event
```

## Før du begynder

- **Dit abonnement.** På OneUptime Cloud kræver skabeloner abonnementet **Growth** eller højere.
- **Din rolle.** At oprette en skabelon kræver **Projektejer**, **Projektadministrator**, **Projektmedlem**, **Vedligeholdelsesadministrator** eller **Vedligeholdelsesmedlem** eller en brugerdefineret rolle, der må oprette skabeloner for planlagt vedligeholdelse.

## Opret en skabelon

:::steps
### Åbn skabelonerne

Gå til **Planlagt vedligeholdelse → Indstillinger → Vedligeholdelsesskabeloner**. **Indstillinger** starter foldet sammen i sidemenuen: fold den ud først. Klik på **Opret Skabelon for planlagt vedligeholdelse**.

### Navngiv skabelonen

Under **Skabeloninformation** giver du den et **Skabelonnavn** og eventuelt en **Skabelonbeskrivelse**, så dit team ved, hvornår den skal bruges.

### Beskriv begivenheden

Under **Detaljer om vedligeholdelse** udfylder du den **Titel** og den **Beskrivelse**, som hver begivenhed fra den starter med. **Ejere** og **Etiketter** venter under **Flere felter**.

### Vælg, hvad den påvirker

Under **Berørte ressourcer** vælger du **Monitorer**, **Skift monitorstatus til** for dem, eventuelle **Andre berørte ressourcer**, statussiderne under **Vis begivenhed på disse statussider** og **Notifikationer til abonnenter**.

### Beslut, om den gentages

Under **Tilbagevendende** lader du **Tilbagevendende begivenhed** være slået fra for en skabelon, du bruger manuelt, eller slår den til, vælger, hvor ofte den gentages, og dens **Tidszone**, og angiver den første begivenheds tidspunkter under **Første begivenhed**. Klik på **Næste** for at gennemgå oversigten, og opret derefter skabelonen.
:::

En skabelon spørger om **Skift monitorstatus til**, selv når den ikke nævner nogen monitorer: statussen gælder også de monitorer, du tilføjer, når du planlægger en begivenhed ud fra den. Under **Andre berørte ressourcer** tager en skabelon de samme ressourcer som en vedligeholdelseshændelse: værter, klynger, databaser, cloud-ressourcer, netværkssteder, tjenester med mere.

## Hvad en skabelon udfylder

| Del af begivenheden                                 | Opret fra skabelon                   | En tilbagevendende begivenhed   |
| --------------------------------------------------- | ------------------------------------ | ------------------------------- |
| **Titel** og **Beskrivelse**                        | Udfyldt, og du kan ændre dem         | Kopieret                        |
| **Monitorer** og **Skift monitorstatus til**   | Udfyldt                              | Kopieret                        |
| **Andre berørte ressourcer**                        | Udfyldt                              | Kopieret                        |
| Statussiderne og **Notifikationer til abonnenter**  | Udfyldt                              | Kopieret                        |
| **Ejere** og **Etiketter**                          | Udfyldt                              | Kopieret                        |
| **Begynder den** og **Slutter den**                 | Den næste hele time, i en time       | Beregnet ud fra tidsplanen      |

## Brug en skabelon

:::steps
### Vælg skabelonen

På **Planlagt vedligeholdelse → Alle vedligeholdelseshændelser** klikker du på **Opret fra skabelon** og vælger en skabelon under **Vælg skabelon for planlagt vedligeholdelse**.

### Kontrollér formularen

Klik på **Opret fra skabelon**. Formularen åbner med skabelonens svar allerede udfyldt. Indstil vinduet, og ret det, denne begivenhed har brug for.

### Opret begivenheden

Gå gennem trinnene med **Næste**, og klik derefter på **Opret vedligeholdelseshændelse** i oversigten.
:::

Når projektet endnu ikke har nogen skabelon, siger **Opret fra skabelon** det og linker til **Vedligeholdelsesskabeloner**.

## Tilbagevendende begivenheder

En tilbagevendende skabelon opretter begivenheden efter en tidsplan. Du angiver, hvor ofte den gentages, hvilken tidszone den holder sig til, og hvornår den første begivenhed oprettes, hvornår den starter, og hvornår den slutter; hver senere begivenhed er den første flyttet hele intervaller frem i den tidszones kalender, på de samme klokkeslæt.

| Felt                                                           | Hvad det betyder                                                                                      |
| -------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| **Tilbagevendende begivenhed**                                 | Slår tidsplanen til.                                                                                  |
| **Hvor ofte vil du have, at denne begivenhed skal gentages?**  | Et tal og en enhed: timer, dage, uger, måneder eller år.                                              |
| **Tidszone**                             | Den tidszone, begivenhederne holder deres klokkeslæt i. En ny skabelon starter med din.             |
| **Første begivenhed planlagt til**                             | Hvornår OneUptime opretter den første begivenhed, og dermed hvornår dens abonnenter får at vide, at den er planlagt. |
| **Første begivenhed starter kl.**                              | Hvornår den første begivenhed starter.                                                                |
| **Første begivenhed slutter kl.**                              | Hvornår den første begivenhed slutter.                                                                |

De første tre står i trinnet **Tilbagevendende**. Den første begivenheds tidspunkter står i trinnet **Første begivenhed**, som vises, når **Tilbagevendende begivenhed** er slået til.

For eksempel et ugentligt vindue, hvor den første begivenhed oprettes en mandag til lørdagen efter:

| Begivenhed   | Oprettet           | Starter            | Slutter            |
| ------------ | ------------------ | ------------------ | ------------------ |
| Den første   | `2030-06-03 09:00` | `2030-06-08 02:00` | `2030-06-08 04:00` |
| Den anden    | `2030-06-10 09:00` | `2030-06-15 02:00` | `2030-06-15 04:00` |

Hver begivenhed holder den første begivenheds klokkeslæt i skabelonens tidszone, også når uret stilles om til sommertid eller vintertid: et vindue fra 02:00 til 04:00 i Berlin ligger dér fra 02:00 til 04:00 både om sommeren og om vinteren. Nogle dage falder sådan ud:

- **En dag, som måneden ikke har.** En månedlig begivenhed den 29., 30. eller 31. ligger på den sidste dag i en kortere måned, for eksempel 30. april eller 28. februar, og igen på sin egen dag i de måneder, der har den. En årlig begivenhed den 29. februar ligger den 28. februar i andre år.
- **Natten, hvor uret stilles frem.** Et tidspunkt, der ikke findes den nat, for eksempel 02:30, når 02:00 springer til 03:00, rykker frem med springet, til 03:30. En begivenhed, hvis start derved rykker forbi dens slutning, beholder den første begivenheds længde.
- **Natten, hvor uret stilles tilbage.** Et tidspunkt, der forekommer to gange den nat, for eksempel 01:30 i New York, er det første af de to.
- **Med få timers mellemrum.** Timer tælles, efterhånden som de går, så en skabelon, der gentages med få timers mellemrum, rykker en time på uret, når det stilles om.
- **En tidszone uden sommertid.** En tidszone, der ikke længere stiller uret om, for eksempel British Columbias (America/Vancouver) siden november 2026, holder den samme forskel til UTC, så intet flytter sig.

En skabelon, der blev oprettet, før skabeloner havde en tidszone, viser **UTC**, den tidszone, dens begivenheder blev beregnet i indtil da. Vælg den tidszone, dens tidspunkter var ment i, så holder hver begivenhed fra dens næste begivenhed den første begivenheds klokkeslæt dér.

Sæt **Første begivenhed planlagt til** så langt før starten, som du vil have, at dine kunder hører om arbejdet. Alle tre tidspunkter skal ligge i fremtiden, når du opretter skabelonen, begivenheden skal oprettes, før den starter og slutter, og den skal starte, før den slutter; formularen siger, hvilken regel et tidspunkt bryder.

Et job kontrollerer de tilbagevendende skabeloner hvert minut. Når en skabelons næste tidspunkt kommer, opretter det begivenheden og flytter tidspunktet frem til tidsplanens næste begivenhed. Har serveren været nede et stykke tid, opretter jobbet alle de begivenheder, det gik glip af, og som ikke er slut endnu. Skabelonlisten viser det tidspunkt i sin kolonne **Tilbagevendende begivenhed**, og **Nej** for en skabelon, der ikke gentages. En begivenhed, der er oprettet ud fra tidsplanen, er som enhver anden: dens regler kører, dens ejere tilføjes, og dens abonnenter får at vide, at den er planlagt.

## Ændr eller stop en skabelon

Åbn en skabelon fra listen for at se dens side:

- **Skabelondetaljer for planlagt vedligeholdelse** viser, hvad nye begivenheder starter med. Dens **Rediger** går gennem **Skabeloninformation**, **Detaljer om vedligeholdelse**, **Statussider** og **Tilbagevendende** og derefter **Første begivenhed** for en skabelon, der gentages.
- **Berørte ressourcer** rummer dens **Monitorer**, deres **Skift monitorstatus til** og dens **Andre berørte ressourcer**, med sin egen **Rediger**.
- **Ejere** viser de personer og teams, der ejer hver begivenhed, der planlægges ud fra den.

Ændringer gælder de begivenheder, der oprettes, efter du har gemt dem; begivenheder, der allerede er oprettet, beholder deres egne værdier. For at stoppe en tidsplan slår du **Tilbagevendende begivenhed** fra under **Rediger** eller sletter skabelonen. En skabelon, der er slået fra, beholder sin tidsplan: slår du den til igen, fortsætter den ved tidsplanens næste tidspunkt og springer de tidspunkter over, hvor den var slået fra. Sletter du en skabelon, bliver de begivenheder, den har oprettet, stående.

## Fejlfinding

:::details Når en tilbagevendende skabelon oprettes, står der, at et tidspunkt skal ligge i fremtiden
Alle tre første tidspunkter skal ligge efter nu, når du opretter den. Flyt dem frem: tidsplanen fortsætter derefter fra den første begivenhed.
:::

:::details En tilbagevendende skabelon oprettede ingen begivenhed
Kontrollér, at **Tilbagevendende begivenhed** stadig er slået til, og se på tidspunktet i listens kolonne **Tilbagevendende begivenhed**: begivenheden oprettes på det tidspunkt, ikke ved sin start. Jobbet kører hvert minut, så giv det et minut.

Siger listen og skabelonens side, at en begivenhed skulle have været oprettet, men ikke er det endnu, kunne OneUptime ikke oprette den. OneUptime prøver igen hvert minut, indtil begivenheden er oprettet, eller dens sluttidspunkt er passeret, og fortsætter så med den næste. På en selvhostet OneUptime siger serverens log hvorfor.
:::

:::details Begivenheder fra en tilbagevendende skabelon ligger en time for tidligt eller for sent, efter at uret er stillet om
Åbn skabelonen, og kontrollér dens **Tidszone**: dens begivenheder holder den første begivenheds klokkeslæt i den tidszone. En skabelon, der blev oprettet, før skabeloner havde en tidszone, viser **UTC**: vælg den tidszone, dens tidspunkter var ment i. Begivenheder, der allerede er oprettet, beholder deres tidspunkter.
:::

:::details En begivenhed fra en skabelon mangler en ressource, jeg valgte
Under **Andre berørte ressourcer** tager en skabelon de samme ressourcetyper som en vedligeholdelseshændelse. Du kan også justere dem på selve begivenheden med **Rediger** på dens kort **Berørte ressourcer**.
:::

## Næste skridt

:::cards
- [Opret vedligeholdelseshændelser](/docs/scheduled-maintenance/creating-events): Formularen, som en skabelon udfylder.
- [Vedligeholdelsestilstande](/docs/scheduled-maintenance/states): Hvordan hver begivenhed går videre, når den er oprettet.
- [Vedligeholdelsesregler og indstillinger](/docs/scheduled-maintenance/settings): Giv hver ny begivenhed ejere og etiketter automatisk.
- [Planlagt vedligeholdelse – Oversigt](/docs/scheduled-maintenance/index): Hvor skabeloner passer ind i resten af vedligeholdelsen.
:::
