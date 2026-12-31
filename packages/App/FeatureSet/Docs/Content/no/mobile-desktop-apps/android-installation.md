# Android-installasjon

Installer **OneUptime On-Call** på en Android-telefon eller et Android-nettbrett, koble appen til ditt OneUptime, og logg inn. Send deg selv en testvarsling etterpå, og la akutte vaktvarslinger ringe gjennom lydløs og Ikke forstyrr.

:::cards
- [Installer appen](#installer-appen): Fra Google Play, eller APK-en på en telefon uten Google Play.
- [Logg inn](#logg-inn): OneUptime Cloud eller ditt eget OneUptime, deretter kontoen din.
- [Sjekk at varsler når telefonen](#sjekk-at-varsler-når-telefonen): Finn telefonen i dashbordet, og test den.
- [Ring gjennom lydløs](#ring-gjennom-lydløs): Kritiske varsler og alarmlyden.
- [Feilsøking](#feilsøking): Problemer med innlogging, varslinger og installasjon.
:::

## Før du begynner

- En telefon eller et nettbrett med Android 7.0 eller nyere.
- En konto i et OneUptime-prosjekt. For å bli varslet må du også ha vakt: se [Eskaleringsregler](/docs/on-call/escalation-rules).
- Adressen til ditt OneUptime: `https://oneuptime.com` på OneUptime Cloud, eller din egen, for eksempel `https://oneuptime.example.com`. Appen kobler bare til over HTTPS.

## Installer appen

:::tabs
@tab Google Play
1. Åpne [OneUptime On-Call på Google Play](https://play.google.com/store/apps/details?id=com.oneuptime.oncall) på telefonen, eller søk etter OneUptime On-Call i Google Play.
2. Trykk på **Installer** og deretter på **Åpne**.

Google Play holder appen oppdatert.
@tab APK
For en telefon uten Google Play. APK-en bygges fra den samme koden for hver OneUptime-versjon og legges ved versjonen på GitHub.

1. Åpne [den nyeste APK-en](https://github.com/OneUptime/oneuptime/releases/latest/download/oneuptime-on-call-android-app.apk) på telefonen.
2. Åpne den nedlastede filen. Hvis Android spør, la nettleseren din installere ukjente apper, og trykk deretter på **Installer**.
3. Åpne OneUptime On-Call fra appene dine.

En APK oppdaterer seg ikke selv: installer den nyeste over den innimellom. Innloggingen og innstillingene dine beholdes.

En telefon uten push-tjenesten fra Google får vaktvarslingene sine gjennom en push-app, for eksempel [ntfy](https://docs.ntfy.sh/subscribe/phone/): Installer en, åpne den én gang, og åpne så OneUptime On-Call. Dette krever en versjon nyere enn 1.8.0. Se [Nå telefoner uten Google](/docs/self-hosted/push-notifications#air-gapped-push-med-unifiedpush).
:::

## Logg inn

```mermaid title="Hva appen gjør når du logger inn"
flowchart TB
    Cloud["Appen åpnes på<br/>innloggingsskjermen<br/>til OneUptime Cloud"]
    Server["Selvdriftet: du bytter<br/>server, og appen<br/>sjekker at ditt<br/>OneUptime svarer"]
    SignIn["Du logger inn: passord,<br/>Google, Microsoft,<br/>passnøkkel eller SSO"]
    Allow["Du tillater varslinger"]
    Register["Appen registrerer<br/>telefonen i hvert av<br/>prosjektene dine"]
    Rules["Hvert prosjekt legger<br/>telefonen til i<br/>«Slik når man meg»"]
    Cloud --> Server --> SignIn --> Allow --> Register --> Rules
```

:::steps
### Koble til ditt OneUptime
Åpne appen. Den åpnes på **Welcome back**, innloggingsskjermen til OneUptime Cloud, `https://oneuptime.com`: på OneUptime Cloud er det ingenting å endre. På et selvdriftet OneUptime trykker du på **Using self-hosted? Change server** nederst, skriver inn adressen til ditt OneUptime på **Connect your workspace** og trykker på **Connect**. Appen går videre så snart `https://<your-oneuptime>/api/status` svarer. Innloggingsskjermen viser deretter ditt OneUptime under **Connected server**.

### Logg inn på kontoen din
Bruk måten kontoen din logger inn på:

- E-postadressen og passordet ditt, deretter **Sign In**. **Forgot password?** sender deg en lenke på e-post for å velge et nytt.
- **Sign in with SSO**, hvis organisasjonen din bruker single sign-on. Velg leverandøren din, eller skriv inn jobb-e-posten din og trykk på **Continue**. En sikker nettleser åpnes, og du er tilbake i appen så snart du har logget inn.
- **Continue with Google** eller **Sign in with Microsoft**, når ditt OneUptime tilbyr dem, slik OneUptime Cloud gjør. En sikker nettleser åpnes, og du er tilbake i appen så snart du har logget inn.
- **Sign in with a passkey**, når du har lagt til en i dashbordet: se [Legg til en passnøkkel](/docs/introduction/your-account#legg-til-en-passnøkkel). Nettleseren åpnes for å bekrefte den og sender deg deretter tilbake.

Med tofaktorautentisering slått på skriver du inn den sekssifrede koden fra autentiseringsappen din, eller en av reservekodene dine. En sikkerhetsnøkkel kan ikke brukes i appen. Krever administratoren din tofaktorautentisering, og du ikke har satt den opp ennå, setter appen først opp en autentiseringsapp sammen med deg.

### Tillat varslinger
Når Android spør om OneUptime On-Call kan sende varslinger, trykker du på **Tillat**. Android 13 og nyere spør; eldre versjoner tillater dem så lenge du ikke slår dem av.

Appen registrerer deretter telefonen i hvert av prosjektene dine. Hvert prosjekt viser den blant push-enhetene dine og legger den til i «Slik når man meg», så varslene dine når den fra nå av.
:::

Appen viser ett prosjekt om gangen: trykk på prosjektets navn øverst på en skjerm for å bytte. Et prosjekt som krever single sign-on, står som **SSO Required** under **Settings → Manage Projects** til du trykker på **Authenticate with SSO** der.

Ved en ny installasjon åpner appen deretter **Get Ready for On-Call** én gang: tre trinn så et varsel når telefonen, også om natten med Ikke forstyrr på. Tillat varslinger, trykk på **Turn On Critical Alerts**, deretter på **Send Test Page**, og bekreft testvarselet fra varslingen. **Not Now** legger skjermen bort, og **Settings → Get Ready for On-Call** åpner den igjen når som helst. Må tilgang til Ikke forstyrr tillates i Android-innstillingene, slås kritiske varsler på så snart du kommer tilbake til appen.

## Sjekk at varsler når telefonen

:::steps
### Finn telefonen i dashbordet
Åpne **Brukerinnstillinger → Varslingsmetoder** og fanen **Push-varslinger** i dashbordet. Telefonen står under **Enheter for push-varslinger** med modellnavnet sitt. Hvert prosjekt har sin egen liste.

### Send en test
Klikk på **Testvarsling** i telefonens rad. En varsling kommer frem på telefonen; trykk på det for å åpne appen.
:::

Vaktreglene dine bestemmer hvilke varsler som går til telefonen, og hvor raskt: se **Brukerinnstillinger → Slik når man meg**. En ny telefon får de samme standardreglene som enhver annen metode du legger til.

## Ring gjennom lydløs

Som standard følger et vaktvarsel telefonens lydinnstillinger: en telefon på lydløs forblir stille, og Ikke forstyrr holder varselet tilbake. Kritiske varsler lar vaktvarsler ringe gjennom begge. De er av til du slår dem på, telefon for telefon.

```mermaid title="Om et vaktvarsel ringer gjennom på Android"
flowchart TB
    Page["Et vaktvarsel<br/>til denne telefonen"]
    Rule{"Regel satt til<br/>Kritisk varsel?"}
    Device{"Critical On-Call<br/>Alerts på?"}
    Quiet["Følger telefonens<br/>lyd og Ikke forstyrr"]
    Loud["Spiller alarmen din<br/>gjennom lydløs og<br/>Ikke forstyrr"]
    Page --> Rule
    Rule -->|"nei: Normal"| Quiet
    Rule -->|"ja"| Device
    Device -->|"nei"| Quiet
    Device -->|"ja"| Loud
```

:::steps
### Slå på Critical On-Call Alerts
Åpne **Settings** i appen, og slå på **Critical On-Call Alerts** under **Notifications**.

### Tillat tilgang til Ikke forstyrr
Android åpner listen **Tilgang til Ikke forstyrr**. Slå på tilgangen for OneUptime On-Call, og gå tilbake til appen: den sjekker tilgangen og sier under bryteren om varsler vil ringe gjennom.

### Velg en alarmlyd
Trykk på **Alarm Sound** under bryteren. I tillegg til telefonens egen lyd tilbyr appen Klaxon, Siren, Digital alarm, Smoke alarm og Rising alarm, som starter lavt og blir sterkere. Trykk på spill av ved siden av en lyd for å høre den. Et kritisk varsel spilles med telefonens alarmvolum, så hold det skrudd opp.

### La det ringe til du svarer
Et varsel spiller lyden sin én gang. Slå på **Ring Until Answered** under alarmlyden, så fortsetter det å ringe til du åpner eller avviser det, i opptil 10 minutter.
:::

Bare vaktvarsler ringer gjennom, og bare fra trinn i «Slik når man meg» som er satt til **Kritisk varsel**, standarden. Et trinn satt til **Normal** følger telefonens innstillinger uansett hva bryteren sier, så du kan bli vekket av en kritisk hendelse og varslet stille om en mindre. Send en **Testvarsling** med telefonen gjort stille på samme måte som om natten, for å høre hva et varsel vil gjøre.

I versjoner nyere enn 1.8.0 ringer et kritisk varsel som en alarm, så du hører det også på en telefon satt til vibrering eller lydløs. Til og med 1.8.0 ringer det bare gjennom Ikke forstyrr: oppdater appen.

**Ring Until Answered** krever også en versjon nyere enn 1.8.0. Ringingen stopper også når du åpner eller bruker appen eller drar ned varslingspanelet, og når varslingen fra en annen app lager lyd. Etter 10 minutter blir varslingen liggende i panelet uten å ringe.

> [!IMPORTANT]
> En Samsung-telefon spiller ingen varslingslyder i det hele tatt på **Lydløs** eller **Vibrer**, så da ringer ingen varsler. Vil du ha en rolig natt, lar du den stå på **Lyd** og slår på **Ikke forstyrr**, eller en modus som Søvn, med alarmer tillatt i den. Appens **Settings** sier det så lenge telefonen står på Lydløs eller Vibrer.

## Unngå at varsler kommer for sent

OneUptime sender vaktvarsler med høy prioritet, som Android leverer selv til en telefon som har ligget i ro i timevis. En telefon som begrenser appens batteribruk, kan likevel holde dem tilbake:

- Åpne **Innstillinger → Apper → OneUptime On-Call → Batteri**, og velg **Ubegrenset**. Noen telefoner kaller det **Appens batteribruk**.
- Sjekk at appens varslinger er på, under **Innstillinger → Apper → OneUptime On-Call → Varslinger**.
- Hold OneUptime On-Call utenfor enhver liste over batterisparing eller sovende apper som telefonen din har.

## Lås appen

Slå på **Biometric Unlock** under **Settings** i appen, så spør appen om fingeravtrykket ditt, ansiktet ditt eller telefonens skjermlås hver gang den starter. Bryteren vises når telefonen har opplåsing med fingeravtrykk eller ansikt satt opp. **Appearance** på samme skjerm velger lyst eller mørkt utseende, eller følger telefonen.

## Oppdater, logg ut eller avinstaller

- **Oppdater.** Google Play oppdaterer appen. For APK-en installerer du den nyeste over den. Appens versjon står nederst på skjermen **Settings**.
- **Logg ut.** **Settings → Sign Out** logger deg ut og fjerner telefonen fra push-enhetene dine i alle prosjekter, sammen med trinnene dens i «Slik når man meg». Logger du inn igjen, kommer den tilbake med standardtrinnene.
- **Avinstaller.** Fjern appen som enhver annen. Var du fortsatt logget inn, blir telefonen stående i listen din til et push til den mislykkes: OneUptime merker den da som **Mottar ikke varslinger**. Slett den oppføringen med **Slett**: installerer du appen igjen og logger inn, legges telefonen til som en ny oppføring med standardreglene.

## Feilsøking

:::details «Could not connect to the server»
Appen nådde ikke `https://<your-oneuptime>/api/status`. Sjekk adressen, inkludert `https://`. Er ditt OneUptime på et privat nettverk, kobler du telefonen til det først, for eksempel via VPN. Åpne den adressen i telefonens nettleser: den viser `{"status":"ok"}` når telefonen når OneUptime.
:::

:::details Det kommer ingen varslinger
- Sjekk i Android-innstillingene at varsler er på for appen, og at Ikke forstyrr er av eller kritiske varsler er på.
- Sjekk at telefonen står under **Push-varslinger** i **Brukerinnstillinger → Varslingsmetoder**, og send den en **Testvarsling**.
- På en telefon uten push-tjenesten fra Google åpner du **Settings** i appen: Der står det når en push-app, for eksempel ntfy, mangler.
- Er telefonen merket **Mottar ikke varslinger**, åpner du appen mens du er logget inn. Den registrerer telefonen på nytt; se [Når en telefon må registreres på nytt](/docs/mobile-desktop-apps/faq-troubleshooting#når-en-telefon-må-registreres-på-nytt).
- Sjekk vaktreglene dine under **Brukerinnstillinger → Slik når man meg**.
- På et selvdriftet OneUptime sjekker du at serveren din når push-reléet sitt: se [Push-varslinger](/docs/self-hosted/push-notifications#nettverkstilgang).
:::

:::details Kritiske varsler er stille på en lydløs telefon
- Oppdater appen: til og med versjon 1.8.0 forblir et kritisk varsel stille på en telefon satt til vibrering eller lydløs.
- Åpne **Settings** i appen: linjene under **Critical On-Call Alerts** sier hva som holder varsler stille, og åpner den riktige innstillingen. Ofte ble ikke tilgang til Ikke forstyrr tillatt: tillat den under **Innstillinger → Varslinger → Tilgang til Ikke forstyrr**, og gå tilbake til appen. Har du valgt en alarmlyd, må også den lydens varselkanal få overstyre Ikke forstyrr.
- Tillat alarmer i Ikke forstyrr, og i hver modus som slår det på.
- La en Samsung-telefon stå på **Lyd**, ikke på **Lydløs** eller **Vibrer**.
:::

:::details «Appen ble ikke installert» når du installerer APK-en
OneUptime On-Call er allerede på telefonen fra en annen kilde, som Google Play, og Android installerer ikke den ene over den andre. Avinstaller den, installer APK-en, og logg inn igjen.
:::

:::details Ingen bryter for Biometric Unlock
Bryteren vises når opplåsing med fingeravtrykk eller ansikt er satt opp i Android-innstillingene.
:::

## Neste trinn

:::cards
- [Vanlige spørsmål og feilsøking](/docs/mobile-desktop-apps/faq-troubleshooting): Hva du gjør når en telefon slutter å få varsler.
- [iOS-installasjon](/docs/mobile-desktop-apps/ios-installation): Den samme appen på en iPhone eller iPad.
- [Eskaleringsregler](/docs/on-call/escalation-rules): Bestem hvem som varsles, og når.
- [Push-varslinger](/docs/self-hosted/push-notifications): Slik sender et selvdriftet OneUptime varslinger til telefoner.
:::
