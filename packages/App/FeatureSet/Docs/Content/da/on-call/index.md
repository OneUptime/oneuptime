# Vagt – Oversigt

Vagt er den måde, OneUptime får en person sat på et problem, på alle tider af døgnet. Når en hændelse, en advarsel eller en episode har brug for nogen, tilkalder dens vagtpolitikker folk niveau for niveau, indtil nogen kvitterer, og hver person nås på den måde, de har valgt: en pushnotifikation, en sms, et opkald, en e-mail eller en chatbesked. Denne side viser, hvordan delene hænger sammen, og hvor hver del findes. Hvert ord, der bruges om vagt, er forklaret med en sætning eller to i [Ordliste](/docs/introduction/glossary#vagtpolitik).

> [!TIP]
> Ny her? Følg guiden først: [Bliv tilkaldt via opkald, SMS eller push](/docs/guides/paging).

:::cards
- [Sådan når et tilkald frem](#sådan-når-et-tilkald-frem): Fra en ny hændelse til den person, der svarer.
- [Byggestenene](#byggestenene): Politikker, eskaleringsregler, vagtplaner, tilsidesættelser og personlige regler.
- [Opsæt vagt](#opsæt-vagt): Fra ingenting til et team, der tilkaldes, i fem trin.
- [Hvor vagt findes](#hvor-vagt-findes): Menuen Vagt, sektion for sektion.
:::

## Sådan når et tilkald frem

```mermaid title="Fra en ny hændelse til den person, der svarer"
flowchart TB
    record["Hændelse, advarsel<br/>eller episode"] --> policy["Dens vagtpolitikker"]
    policy --> level["Den næste<br/>eskaleringsregel"]
    level --> people["Hvem der har vagt,<br/>teams og personer"]
    people --> rules["Deres personlige<br/>vagtregler"]
    rules --> ack{"Kvitteret<br/>i tide?"}
    ack -->|"Ja"| stop["Tilkaldet stopper"]
    ack -->|"Nej"| level
```

1. En ny hændelse, advarsel eller episode kører straks sine vagtpolitikker: dem, der er valgt på den, og dem, dens vagtregler tilføjer. Hver politik kører for sig. En vagtregel sat til **Kun i arbejdstiden** lader de politikker, den tilføjer, vente, til arbejdstiden begynder.
2. En politiks første eskaleringsregel tilkalder med det samme: den, der har vagt i dens vagtplaner lige nu, hvert medlem af dens teams og de personer, den nævner.
3. Er en af dem fraværende, sender en brugertilsidesættelse tilkaldet til den person, der dækker for dem, eller springer dem over.
4. Hver person nås, som deres »Sådan når man mig« siger: hvilken af deres metoder der prøves, og efter hvor lang tid. Et tilkald uden regel når dem alligevel på de metoder, de har bekræftet.
5. Kvitterer ingen, før reglens ventetid er gået, tilkalder den næste regel. Efter den sidste starter politikken forfra, hvis den gentages, og ellers stopper den.

At kvittere for eller løse hændelsen, advarslen eller episoden stopper alle politikker, der stadig tilkalder for den. OneUptime fører kørende politikker et skridt videre hvert minut og registrerer hver kørsel, regel for regel, i **Udførelseslogs**.

Første gang et tilkald når frem til nogen, registrerer OneUptime det på hændelsen, advarslen eller episoden som `First Paged At`. En måling kan tælle derfra: **Tid til bekræftelse efter tilkald** måler, hvor lang tid folk var om at svare, når de først var tilkaldt, ikke hvor længe hændelsen, advarslen eller episoden ventede, før nogen blev tilkaldt. Se [Tid til bekræftelse efter tilkald](/docs/incidents/settings#tid-til-bekræftelse-efter-tilkald).

> [!NOTE]
> En hændelse, advarsel eller episode, der oprettes allerede bekræftet eller løst, kører ingen af sine politikker, og dens feed siger det. Se [Oprettet allerede bekræftet eller løst](/docs/alerts/index#oprettet-allerede-bekræftet-eller-løst).

## Byggestenene

Se [Ordliste](/docs/introduction/glossary) for de ord, der bruges på tværs af OneUptime.

| Del | Hvad den afgør | Læs mere |
| --- | --- | --- |
| Vagtpolitik | Hvem der tilkaldes om en hændelse eller advarsel, niveau for niveau | [Vagtpolitikker](/docs/on-call/policies) |
| Eskaleringsregel | Ét niveau i en politik: hvem det tilkalder, og hvor længe det venter på en kvittering | [Eskaleringsregler](/docs/on-call/escalation-rules) |
| Vagtplan | Hvem der har vagt på et givet tidspunkt, efterhånden som folk skiftes | [Vagtplaner](/docs/on-call/schedules) |
| Brugertilsidesættelse | Hvem der dækker for nogen, mens de er fraværende | [Brugertilsidesættelser](/docs/on-call/user-overrides) |
| Sådan når man mig | Hvordan én person nås: hvilken metode, og efter hvor lang tid | [Sådan når man mig](/docs/notifications/on-call-rules) |
| Politik for indgående opkald | Et telefonnummer, der ringer til den, der har vagt | [Politik for indgående opkald](/docs/on-call/incoming-call-policy) |

Politikker, eskaleringsregler, vagtplaner og tilsidesættelser hører til projektet, under **Vagt**. Notifikationsmetoder og »Sådan når man mig« hører til hver person, under **Brugerindstillinger**: en administrator kan se nogens opsætning, men kun personen selv kan bekræfte sin telefon eller e-mail. Se [Sådan når OneUptime dig](/docs/notifications/index).

## Opsæt vagt

:::steps
### Byg en vagtplan

Åbn **Vagt** fra menuen **Produkter**, og gå til **Vagtplaner**. Klik på **Opret vagtplan**, giv den et navn, og vælg under **Hvem skiftes til at have vagt?** personerne i den rækkefølge, de skiftes. Se [Vagtplaner](/docs/on-call/schedules).

### Opret en politik

Gå til **Vagtpolitikker**, og klik på **Opret vagtpolitik**. Vælg vagtplanen under **Hvem tilkaldes først?**. Den bliver politikkens første eskaleringsregel, **Level 1**, som venter 30 minutter på en kvittering.

### Tilføj de næste niveauer

Klik på politikkens side **Eskaleringsregler** på **Tilføj eskaleringsregel** for hvert niveau efter det første: den næste person i samme vagtplans rotation, en teamleder, en chef. Se [Eskaleringsregler](/docs/on-call/escalation-rules).

### Kør politikken automatisk

Et projekts første politik kan gøre det allerede, når den oprettes: lad **Udløs den ved hver ny hændelse og hver ny advarsel** være slået til. En senere politik får samme spørgsmål, slået fra fra start. For at køre en politik for kun nogle hændelser eller advarsler, fx alle kritiske, går du til **Hændelser → Regler → Vagtregler** eller **Advarsler → Regler → Vagtregler** og tilføjer en regel, der matcher dem. Se [Hvad der kører en politik](/docs/on-call/policies#hvad-der-kører-en-politik).

### Tjek, at alle kan nås

Åbn **Vagt → Parathed**. Alle, dine politikker kan tilkalde, står som **Klar**, **Kræver opsætning** eller **Utilgængelig**, med det, der mangler. Se [Parathed og rapporter](/docs/on-call/readiness).
:::

> [!NOTE]
> I OneUptime Cloud er vagtpolitikker og eskaleringsregler med i alle abonnementer. Vagtplaner, brugertilsidesættelser, udførelseslogs og rapporten over vagttid kræver abonnementet **Growth**.

## Hvor vagt findes

Åbn **Vagt** fra menuen **Produkter** i den øverste bjælke. Den åbner på **Vagtpolitikker**, på `/dashboard/{projectId}/on-call-duty/policies`, og dens sidemenu rummer resten:

| Sektion | Sider |
| --- | --- |
| **Politikker** | **Vagtpolitikker**, **Parathed**: hvem dine politikker faktisk kan nå, og **Indgående opkaldspolitikker**: et telefonnummer, der ringer til den, der har vagt |
| **Vagtplaner** | **Vagtplaner**, **Tidslinje for vagtplaner**, **Brugertilsidesættelser**: hvem der dækker for nogen, mens de er fraværende, **Helligdagskalendere**: helligdage registreret én gang for de lag og arbejdstider, der springer dem over, og **Kalenderfeeds** |
| **Avanceret** | **Udførelseslogs** og **Arkiverede politikker** |
| **Rapporter** | **Brugerens vagttid**: hvor længe hver person havde vagt |
| **Arbejdsområde** | **Slack**, **Microsoft Teams**, **Mattermost** og **Matrix**: regler, der sender vagthændelser til en kanal |
| **Indstillinger** | **Brugerdefinerede felter**, **Etiketregler**, **Ejerregler** og **Sms- og opkaldsgrænser**: hvor mange sms'er og opkald en storm af advarsler sender til én person |
| **Udvikler** | **Terraform**, **Crossplane**, **API**, **CLI** og **AI-assistenter**: vagt sat op fra kode |

**Politikker** og **Vagtplaner** er åbne; de andre sektioner starter foldet sammen, og en sektion åbner af sig selv, når du er på en af dens sider. **Arbejdsområde** viser de chatværktøjer, projektet har forbundet, eller **Forbind et arbejdsområde**, når det ikke har nogen.

Mens du har vagt for en politik, i et hvilket som helst af dine projekter, står der **På vagt** i topbjælken. På en lille skærm er det et grønt telefonrør. Klik på det for at åbne **Mine vagtpolitikker**: alle politikker, du har vagt for, i alle dine projekter, og om du er nævnt direkte, via et team eller via en vagtplan.

## Fejlfinding

:::details Ingen blev tilkaldt for en ny hændelse
Åbn hændelsens side **Vagtudførelser**. Er den tom, havde hændelsen ingen vagtpolitik: ingen blev valgt på den, og ingen vagtregel matchede den. En kørsel med **Udførelse fuldført - ingen underrettet** gik gennem alle eskaleringsregler uden at finde nogen: som regel en vagtplan, hvor ingen har vagt. Se [Udførelseslogs](/docs/on-call/policies#udførelseslogs). En kørsel med **Venter** venter på arbejdstiden for en vagtregel sat til **Kun i arbejdstiden** og tilkalder ingen, før den begynder. En kørsel, der ikke fandt nogen, mens en vagtplan var uden for vagttid, venter i stedet på vagtplanens [vagttider](/docs/on-call/schedules#vagttider).
:::

:::details Nogen blev tilkaldt på den forkerte kanal, eller slet ikke
Åbn **Vagt → Parathed**, og klik på **Dækning** i personens række. Den viser de metoder, personen har bekræftet, og hver alvorlighed, personen ikke har en regel for. Kun personen selv kan rette det, under **Brugerindstillinger**: send en påmindelse om opsætningen fra samme side. Se [Parathed og rapporter](/docs/on-call/readiness). På OneUptime Cloud kan en telefon, der blokerer ukendte opkald, tavsgøre et kald: føj [OneUptimes numre](/docs/on-call/phone-number-whitelist) til dens tilladelsesliste.
:::

:::details En person på ferie bliver stadig tilkaldt
Tilføj en brugertilsidesættelse med personen under **Hvem er fraværende?**. En på en vagtplans side **Tilsidesættelser** gælder kun for den vagtplan; en under **Vagt → Vagtplaner → Brugertilsidesættelser** gælder for alle politikker; en på en politiks egen side **Brugertilsidesættelser** gælder kun for den politik. Se [Brugertilsidesættelser](/docs/on-call/user-overrides).
:::

## Næste trin

:::cards
- [Vagtpolitikker](/docs/on-call/policies): Opret en politik, afgør, hvad der kører den, og læs, hvad den gjorde.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Tilkald folk niveau for niveau, indtil nogen svarer.
- [Vagtplaner](/docs/on-call/schedules): Rotationer, lag og overdragelser.
- [Sådan når OneUptime dig](/docs/notifications/index): De metoder og regler, der afgør, hvordan hver person nås.
:::
