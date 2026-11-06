# Notifications push

OneUptime alerte les personnes sur leur téléphone via l'application mobile **OneUptime On-Call**, et dans leur navigateur via Web Push. Les push mobiles reposent sur **Expo Push** : une instance auto-hébergée les envoie par défaut via le relais push de OneUptime ; elle a donc besoin d'un accès réseau sortant vers le relais, et d'aucun identifiant Expo, Apple ou Google qui lui soit propre.

:::cards
- [Choisir comment les push sont envoyés](#configuration-auto-hébergée): Le relais push, ou votre propre jeton d'accès Expo.
- [Ouvrir le pare-feu](#accès-réseau): Les adresses que joignent votre serveur et les appareils de vos équipes.
- [Sonner malgré le mode silencieux](#alertes-dastreinte-critiques-outrepasser-le-mode-silencieux): Faire sonner les alertes d'astreinte sur un téléphone en sourdine.
- [Réparer les push qui n'arrivent jamais](#dépannage): Ce que signifie chaque erreur d'Expo.
- [Désactiver le push](#désactiver-le-push-sur-tout-le-serveur): Ne rien envoyer via Expo, le relais ou les navigateurs.
- [Alerter les téléphones sans Google](#push-en-réseau-isolé-avec-unifiedpush): Par une application de push comme ntfy, sur votre propre réseau.
:::

## Fonctionnement

```mermaid title="Comment un push atteint un téléphone ou un navigateur"
flowchart TB
    Server["Votre serveur<br/>OneUptime"]
    Relay["Relais push<br/>de OneUptime"]
    Expo["Expo Push"]
    APNs["Apple APNs"]
    FCM["Google FCM"]
    Phone["Application<br/>OneUptime On-Call"]
    PushService["Le service push<br/>du navigateur"]
    Browser["Navigateur"]
    Server -->|"pas d'EXPO_ACCESS_TOKEN"| Relay
    Server -->|"EXPO_ACCESS_TOKEN<br/>défini"| Expo
    Relay --> Expo
    Expo --> APNs
    Expo --> FCM
    APNs --> Phone
    FCM --> Phone
    Server -->|"Web Push<br/>(VAPID)"| PushService
    PushService --> Browser
```

L'application mobile OneUptime enregistre un jeton Expo Push auprès du backend. Le backend envoie les notifications via le relais push de OneUptime, ou directement à Expo lorsque `EXPO_ACCESS_TOKEN` est configuré. Expo transmet les messages à Apple APNs ou à Google FCM pour qu'ils soient livrés à l'appareil.

Les notifications Web Push continuent d'utiliser des clés VAPID et le protocole Web Push.

## Configuration auto-hébergée

Aucun identifiant Expo n'est nécessaire sur le serveur avec l'application mobile officielle et le relais par défaut. Pour une livraison directe par Expo, configurez `EXPO_ACCESS_TOKEN` avec des identifiants adaptés au projet Expo de votre application. Le Web Push nécessite une paire de clés VAPID, et OneUptime crée la sienne.

| Variable | Valeur Helm | Par défaut | Rôle |
| --- | --- | --- | --- |
| `PUSH_NOTIFICATION_RELAY_URL` | `pushNotification.relayUrl` | `https://oneuptime.com/api/notification/push-relay/send` | Où vont les push mobiles tant que `EXPO_ACCESS_TOKEN` n'est pas défini. |
| `EXPO_ACCESS_TOKEN` | `expo.accessToken` | Vide | Envoie les push mobiles directement à Expo, avec le jeton de votre projet Expo. |
| `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` | `pushNotification.relayServerEnabled` | Vide | Relaie les push mobiles d'autres serveurs OneUptime, avec le `EXPO_ACCESS_TOKEN` de ce serveur. Vide signifie désactivé, sauf si `BILLING_ENABLED` vaut `true`. |
| `VAPID_PUBLIC_KEY` | `vapid.publicKey` | Vide | La moitié publique de la paire de clés avec laquelle les navigateurs s'abonnent. |
| `VAPID_PRIVATE_KEY` | `vapid.privateKey` | Vide | La moitié privée, qui signe chaque Web Push. |
| `VAPID_SUBJECT` | `vapid.subject` | Vide | Une adresse de contact à laquelle les services push des navigateurs peuvent vous joindre : une adresse `https://`, ou `mailto:` suivi d'une adresse e-mail. Vide signifie `https://` et votre `HOST`. |

Tant que les deux clés sont vides, OneUptime crée la paire lui-même : `npm start` en écrit une dans `config.env`, et partout ailleurs, comme sur Kubernetes, OneUptime en crée une à son premier démarrage et la conserve dans sa base de données, avec la clé privée chiffrée. Pour utiliser votre propre paire, définissez les deux clés. Conservez la paire : les navigateurs abonnés avec une paire de clés cessent de recevoir les push quand elle change.

:::tabs
@tab Docker Compose
```bash title="config.env"
VAPID_PUBLIC_KEY=your-public-key
VAPID_PRIVATE_KEY=your-private-key
VAPID_SUBJECT=mailto:oncall@example.com
# Leave unset to send mobile pushes through the push relay.
EXPO_ACCESS_TOKEN=
```
@tab Kubernetes
```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  privateKey: your-private-key
  subject: mailto:oncall@example.com
# Leave empty to send mobile pushes through the push relay.
expo:
  accessToken:
```

:::details Conserver la clé privée dans un Secret
`vapid.privateKey` conserve la clé privée dans les valeurs de la release, que Helm enregistre à chaque révision. Pour qu'elle n'y figure pas, placez-la dans un Secret Kubernetes du namespace de OneUptime, sous `privateKey`, et indiquez plutôt ce Secret :

```bash
kubectl create secret generic oneuptime-vapid \
  --namespace oneuptime \
  --from-literal=privateKey=your-private-key
```

```yaml title="values.yaml"
vapid:
  publicKey: your-public-key
  existingSecret:
    name: oneuptime-vapid
  subject: mailto:oncall@example.com
```

Définissez `vapid.privateKey` ou `vapid.existingSecret.name`, pas les deux : le chart refuse les deux à la fois. Si votre Secret contient la clé privée sous une autre clé, indiquez cette clé dans `vapid.existingSecret.privateKeyKey`. La clé publique reste dans `vapid.publicKey` : chaque navigateur la reçoit.
:::
:::

## Accès réseau

| Sens | Destination | Protocole / port | Quand c'est nécessaire |
| --- | --- | --- | --- |
| OneUptime → relais push par défaut | `https://oneuptime.com/api/notification/push-relay/send`, `https://oneuptime.com/api/notification/push-relay/receipts` | HTTPS / TCP 443 | Push mobile lorsque `EXPO_ACCESS_TOKEN` n'est pas défini. |
| OneUptime → Expo | `https://exp.host/--/api/v2/push/send`, `https://exp.host/--/api/v2/push/getReceipts` | HTTPS / TCP 443 | Push mobile direct lorsque `EXPO_ACCESS_TOKEN` est défini. |
| OneUptime → service push du navigateur | Le point de terminaison HTTPS enregistré dans l'abonnement push du navigateur | HTTPS / normalement TCP 443 | Web Push. |
| Application mobile ou navigateur → OneUptime | Votre nom d'hôte OneUptime | HTTPS / TCP 443 | Se connecter, enregistrer l'appareil et ouvrir les liens des notifications. |
| OneUptime et les téléphones → votre serveur de push pour UnifiedPush | L'adresse du serveur de push que vous exploitez | HTTPS ou HTTP / le port du serveur de push | Push vers les téléphones Android par UnifiedPush. |

Si vous modifiez `PUSH_NOTIFICATION_RELAY_URL`, autorisez son nom d'hôte de destination et le port configuré. Un relais personnalisé doit implémenter l'API de relais de OneUptime. Ces valeurs par défaut et le basculement entre relais et livraison directe sont définis dans [la configuration de OneUptime](https://github.com/OneUptime/oneuptime/blob/main/config.example.env) et dans [le service push](https://github.com/OneUptime/oneuptime/blob/main/rust/crates/ou-notifications/src/push_support.rs). Les requêtes directes à Expo utilisent le point de terminaison documenté dans [le guide d'envoi d'Expo](https://docs.expo.dev/push-notifications/sending-notifications/). OneUptime lit les accusés de livraison auprès du relais à la même adresse, avec `/receipts` à la place de `/send`. Un relais sans cette route livre quand même les push ; un appareil dont l'application a été supprimée n'est alors repéré que lorsqu'un push ultérieur vers lui est refusé.

Un serveur OneUptime auto-hébergé ne relaie les push d'autres serveurs qu'avec `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED=true` et son propre `EXPO_ACCESS_TOKEN` ; sans ce réglage, il répond 404 à cette adresse. Activez-le uniquement sur le serveur par lequel vos autres serveurs OneUptime envoient, et ne laissez que ces serveurs atteindre cette adresse.

Pour le Web Push, autorisez les hôtes réels des points de terminaison d'abonnement des navigateurs qu'utilise votre équipe. OneUptime accepte `fcm.googleapis.com`, `android.googleapis.com`, `jmt17.google.com`, `push.services.mozilla.com`, `notify.windows.com` et `push.apple.com`, y compris leurs sous-domaines. Des exemples typiques sont `updates.push.services.mozilla.com` et `web.push.apple.com`. L'[abonnement push du navigateur](https://developer.mozilla.org/en-US/docs/Web/API/PushSubscription) fournit la destination ; n'autoriser qu'Expo ou le relais de OneUptime ne permet pas le Web Push.

Autorisez la résolution DNS et le TLS sortant depuis le processus OneUptime qui envoie les notifications. Son magasin de confiance doit valider le certificat de la destination, et les proxys doivent laisser passer les requêtes d'API sans authentification interactive. Les fournisseurs de push n'appellent aucun webhook sur votre serveur OneUptime : le serveur peut donc rester privé si les appareils des utilisateurs y accèdent par un VPN ou une autre connexion privée. Un serveur sans accès à son relais ni aux services push externes ne peut pas livrer ces notifications.

La connectivité des appareils est une exigence distincte. Les appareils iOS ont besoin d'accéder à APNs, généralement en TCP 5223 avec repli sur TCP 443 ; consultez [les exigences réseau actuelles d'Apple](https://support.apple.com/en-us/102266) pour les plages de destination. Les appareils Android ont besoin d'accéder à FCM en TCP 5228–5230 et 443 ; utilisez [les recommandations actuelles de Google sur les hôtes et les pare-feu](https://firebase.google.com/docs/cloud-messaging/network-configuration). Ces ports des appareils n'ont pas besoin d'être ouverts en entrée sur OneUptime, et le flux côté serveur utilise le relais ou Expo au lieu de se connecter directement à APNs/FCM.

:::steps
1. Vérifiez le DNS et le HTTPS depuis le conteneur ou le pod qui envoie les notifications vers la destination de votre mode de livraison : le relais, Expo ou le service push d'un navigateur.
2. Envoyez un test depuis **Paramètres utilisateur > Méthodes de notification > Notifications push** avec **Notification de test**, et confirmez qu'il arrive sur un appareil enregistré. Pour le Web Push, testez chaque navigateur séparément.
3. Cherchez les erreurs du relais, d'Expo ou du Web Push dans les logs de OneUptime ; un envoi réussi à l'API ne confirme pas à lui seul la livraison sur l'appareil.
:::

Pour les push mobiles, OneUptime lit aussi l'accusé de livraison d'Expo environ 15 minutes après chaque push : un push qui n'a jamais atteint l'appareil apparaît alors comme non livré dans le journal des push et, pour une alerte d'astreinte, sur la chronologie d'astreinte.

## Envoyer une notification push de test

Un administrateur principal peut vérifier le push du côté du serveur : **Envoyer une notification push de test**, dans **Admin Dashboard > Paramètres > Notifications push**, envoie un push de test aux téléphones et aux navigateurs qu'il a enregistrés, et à personne d'autre. Quand rien ne peut partir, il dit pourquoi : le push est désactivé, rien n'est enregistré ou le serveur n'a pas de clés VAPID pour un navigateur.

## Désactiver le push sur tout le serveur

Si rien ne doit quitter votre réseau via Expo, le relais push ou le service push d'un navigateur, un administrateur principal peut désactiver le push dans **Admin Dashboard > Paramètres > Notifications push** : désactivez **Send push notifications** et confirmez.

Tant que le push est désactivé :

- Rien n'est envoyé par push aux téléphones ni aux navigateurs, dans aucun projet. Cela vaut aussi pour les téléphones qui reçoivent leurs alertes par [UnifiedPush](#push-en-réseau-isolé-avec-unifiedpush).
- Aucun appareil ne peut être enregistré. L'onglet **Notifications push** de chaque personne, sous **Paramètres utilisateur > Méthodes de notification**, indique que le push est désactivé, et « Comment me joindre » ne propose aucun appareil push.
- Une alerte passant par une règle push n'est pas envoyée. Le journal d'astreinte de la personne indique `Push notification not sent: Push notifications are turned off on this server.`
- La disponibilité d'astreinte compte les appareils push comme inutilisables, et le repli les ignore. Une personne dont la seule méthode vérifiée est un appareil push apparaît comme injoignable.

Pour continuer à joindre les personnes sur leur téléphone, ajoutez un [canal personnalisé](/docs/self-hosted/custom-notification-channels) pour votre propre application ou passerelle. Chaque serveur OneUptime relit l'interrupteur dans les 10 secondes qui suivent un changement. Quand le push est réactivé, les appareils sont de nouveau enregistrés depuis l'application mobile à son prochain démarrage, ou depuis le navigateur. Les canaux personnalisés de l'édition Enterprise prennent en charge les webhooks HTTP et, nativement, les [courtiers MQTT](/docs/self-hosted/custom-notification-channels#transport-par-courtier-mqtt), pour distribuer des notifications push mobiles en réseau isolé.

## Alertes d'astreinte critiques (outrepasser le mode silencieux)

Par défaut, une notification push obéit au téléphone : un téléphone en silencieux reste silencieux, et Ne pas déranger retient la notification. Pour une personne d'astreinte, c'est le mauvais comportement à 3 h du matin ; l'application mobile propose donc un réglage par appareil – **Settings > Notifications > Critical On-Call Alerts** – qui permet aux *alertes d'astreinte seulement* de faire du son malgré les deux.

La portée est volontairement étroite. Seules les alertes produites par une règle de notification d'astreinte sont concernées. Les notifications aux propriétaires, les avis de nouvelle note, les mises à jour de changement d'état et les notifications de moniteur ne sont jamais escaladées, quoi que dise ce réglage.

```mermaid title="Quand une alerte d'astreinte sonne malgré le mode silencieux"
flowchart TB
    Page["Une alerte d'astreinte"]
    Rule{"Sa règle d'astreinte est<br/>sur « Alerte critique » ?"}
    Device{"Critical On-Call Alerts<br/>activé pour cet appareil ?"}
    OS{"Le système du téléphone<br/>autorise les alertes critiques ?"}
    Loud["Joue un son malgré le<br/>mode silencieux et Ne pas déranger"]
    Quiet["Livrée en silence,<br/>comme tout autre push"]
    Page --> Rule
    Rule -->|"oui"| Device
    Rule -->|"non"| Quiet
    Device -->|"oui"| OS
    Device -->|"non"| Quiet
    OS -->|"oui"| Loud
    OS -->|"non"| Quiet
```

Quatre conditions doivent toutes être remplies pour qu'une alerte outrepasse le mode silencieux. S'il en manque une, l'alerte est quand même livrée – simplement en silence.

1. **La personne l'a activé pour cet appareil.** Enregistré par appareil, désactivé par défaut, dans `UserPush.isCriticalAlertEnabled`. Le téléphone et la tablette d'une même personne sont des décisions distinctes. Les versions de l'application postérieures à 1.6.0 le signalent de nouveau à chaque ouverture, comme désactivé tant que les réglages du téléphone lui-même n'autorisent pas les alertes critiques, afin que la liste des appareils montre ce que le téléphone fera vraiment.
2. **La règle d'astreinte qui a envoyé l'alerte le demande.** Sous **Paramètres utilisateur > Comment me joindre**, chaque règle qui notifie un téléphone est réglée sur « Alerte critique », la valeur par défaut, ou sur « Standard », qui suit les réglages sonores du téléphone – ainsi une personne peut être réveillée pour un incident critique et prévenue en silence pour un incident mineur. Enregistré par règle dans `UserNotificationRule.pushNotificationLevel`.
3. **Le serveur marque l'alerte comme critique.** Il envoie la charge utile de son critique d'APNs plus `interruptionLevel: critical` pour iOS, et cible un canal de notification critique pour Android : `oncall_critical`, ou le canal propre à l'alarme choisie (voir [Choisir le son d'alarme](#choisir-le-son-dalarme)).
4. **Le système d'exploitation l'autorise**, et c'est là que les deux plateformes diffèrent.

:::tabs
@tab iOS
Les alertes critiques sur iOS nécessitent l'entitlement `com.apple.developer.usernotifications.critical-alerts`, qu'Apple accorde par compte développeur, sur demande, aux applications qui avertissent les gens d'événements urgents. Demandez-le via [le formulaire de demande Critical Alerts d'Apple](https://developer.apple.com/contact/request/notifications-critical-alerts-entitlement/).

L'application officielle **OneUptime On-Call** de l'App Store possède l'entitlement à partir de la **version 1.5.0**. Les versions antérieures ne l'ont pas, et iOS ne leur propose jamais les alertes critiques : mettez donc l'application à jour avant d'activer le réglage.

Si vous compilez l'application vous-même, l'entitlement est facultatif. Un profil de provisionnement ne peut pas porter un entitlement qui n'a pas été accordé à l'équipe, et une compilation qui en déclare un qu'elle ne peut pas porter **échoue à la signature**. Seul le profil `production` de `packages/MobileApp/eas.json` l'active, car Apple l'a accordé à l'équipe qui publie l'application officielle. Un fork qui signe avec sa propre équipe Apple doit supprimer cette entrée `env` jusqu'à ce qu'Apple accorde aussi l'entitlement à cette équipe. Ensuite, activez-le à la compilation :

```bash
EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT=true npx expo prebuild
```

ou ajoutez `EXPO_IOS_CRITICAL_ALERTS_ENTITLEMENT: "true"` au bloc `env` du profil de compilation dans `packages/MobileApp/eas.json`.

Sur l'appareil, activez **Settings > Notifications > Critical On-Call Alerts** dans l'application, et autorisez les alertes critiques quand iOS le demande. iOS n'ajoute un interrupteur **Critical Alerts** pour l'application, sous **Settings > Notifications > OneUptime On-Call** dans les réglages iOS, qu'après que l'application a demandé l'autorisation : cet interrupteur n'existe donc pas avant que vous activiez le réglage dans l'application. Si vous refusez la demande, vous pourrez autoriser les alertes critiques plus tard avec cet interrupteur dans les réglages iOS.

Sur une compilation sans l'entitlement, iOS n'affiche ni demande ni interrupteur, et l'écran de réglages de l'application indique que cette version de l'application ne peut pas recevoir d'alertes critiques. Elle n'envoie pas la personne chercher un interrupteur qu'iOS n'affiche pas.
@tab Android
Android n'a pas d'étape d'approbation par le fabricant, mais le contournement de Ne pas déranger est accordé par l'utilisateur sur un écran système plutôt que par une demande dans l'application. Quand une personne active le réglage, l'application lui ouvre **Settings > Notifications > Do Not Disturb access** et vérifie à nouveau à son retour.

Dans les versions ultérieures à la 1.8.0, l'application joue une alerte critique comme une **alarme**, au volume d'alarme du téléphone. Qu'on l'entende ou non dépend de la façon dont le téléphone a été mis en silencieux :

| Le téléphone est sur | La plupart des téléphones Android | Téléphones Samsung |
| --- | --- | --- |
| Ne pas déranger, ou un mode qui l'active | Sonne | Sonne, avec le téléphone sur Son |
| Vibreur ou Muet | Sonne | Reste silencieux |
| Ne pas déranger qui coupe aussi les alarmes | Peut rester silencieux | Peut rester silencieux |

- **Samsung** : sur Vibreur et sur Muet, le téléphone ne joue aucun son de notification, donc aucune alerte ne sonne. Pour une nuit calme, laissez-le sur Son et activez Ne pas déranger, ou un mode comme Sommeil.
- **Ne pas déranger** laisse passer les alarmes, sauf si quelqu'un les y a désactivées. Là où elles le sont, une alerte sonne quand même avec l'accès décrit ci-dessus, tant que le téléphone est sur Son et que le mode n'a pas sa propre liste d'applications autorisées.

L'écran des réglages de l'application indique quand quelque chose sur le téléphone rendrait une alerte muette, et quoi faire. Jusqu'à la version 1.8.0, une alerte critique ne sonne qu'à travers Ne pas déranger, et reste silencieuse sur Vibreur et sur Muet sur tous les téléphones.

Le serveur n'a pas besoin d'être mis à jour pour cela. Il nomme le canal de notification `oncall_critical`, ou celui de l'alarme choisie, comme avant, et l'application joue l'alerte sur le canal d'alarme qu'elle garde pour lui. Android fige le son d'un canal à sa première création : la mise à jour apporte donc de nouveaux canaux, et garde l'importance, la vibration et le son qu'une personne avait choisis pour les anciens.
:::

Pour vérifier que cela fonctionne, envoyez une notification de test à l'appareil depuis **Paramètres utilisateur > Méthodes de notification > Notifications push**. Si l'appareil a les alertes critiques activées, le test est lui aussi envoyé comme alerte critique – mettez donc d'abord le téléphone en silencieux, comme il l'est la nuit, et vous entendrez si une vraie alerte vous atteindrait. La même liste indique pour chaque appareil si les alertes critiques sont activées et, pour un téléphone où elles ne le sont pas, comment les activer.

### Choisir le son d'alarme

Une alerte critique joue le son d'alerte critique propre au téléphone, sauf si la personne en choisit un autre. Dans l'application, **Settings > Notifications > Alarm Sound**, affiché dès que Critical On-Call Alerts est activé, propose cinq alarmes plus fortes, faites pour réveiller : Klaxon, Siren, Digital alarm, Smoke alarm et Rising alarm, qui commence doucement puis devient de plus en plus fort. Chacune peut être écoutée avant d'être choisie. Le choix appartient à l'appareil et est enregistré dans `UserPush.criticalAlertSound`, et la notification de test le joue aussi.

- **iOS** : l'alerte nomme le son, et iOS le joue depuis l'application malgré le mode silencieux, au volume choisi sur le même écran : 25 %, 50 %, 75 % ou 100 %, la valeur par défaut. Le volume est enregistré dans `UserPush.criticalAlertVolume`.
- **Android** : chaque alarme a son propre canal de notification, car Android fixe le son d'un canal à sa création. Le serveur nomme le canal de l'alarme choisie (`oncall_critical_klaxon`, `oncall_critical_siren`, etc.), et l'alerte sonne au volume d'alarme du téléphone.

Un appareil garde le son du système jusqu'à ce qu'il exécute une version de l'application qui propose ce choix : une ancienne application ne reçoit donc jamais une alarme qu'elle n'a pas.

Sur Android, dans les versions ultérieures à la 1.8.0, **Ring Until Answered**, sous Alarm Sound, fait sonner une alerte critique jusqu'à ce que la personne l'ouvre ou la balaie, pendant 10 minutes au plus. L'option reste désactivée tant que la personne ne l'active pas, et le choix reste sur le téléphone : le serveur envoie l'alerte comme avant. iOS joue le son d'une alerte une seule fois.

### Répéter une alerte jusqu'à sa prise en compte

Une règle push peut renvoyer son alerte jusqu'à ce que quelqu'un la prenne en compte. Sous **Paramètres utilisateur > Comment me joindre**, réglez **Répéter jusqu'à la prise en compte** en ajoutant une règle push, ou modifiez-le plus tard sur la ligne de la règle : chaque minute, ou toutes les 2, 3, 5, 10, 15 ou 30 minutes. L'alerte est renvoyée à cet intervalle, 10 fois de plus au maximum, et s'arrête dès que l'incident, l'alerte ou l'épisode est pris en compte. Une alerte qui continue après une prise en compte, comme une nouvelle alerte, se répète jusqu'à ce qu'une personne qu'elle a alertée réponde ou que l'incident, l'alerte ou l'épisode soit résolu : [Quand plusieurs politiques alertent](/docs/on-call/policies#quand-plusieurs-politiques-alertent) les liste. Enregistré par règle dans `UserNotificationRule.repeatEveryMinutes`, où 0, la valeur par défaut, envoie l'alerte une seule fois.

## Dépannage

### Les notifications push n'arrivent pas

- Assurez-vous que l'application mobile a été compilée avec EAS Build (Expo Go ne prend pas en charge les notifications push)
- Vérifiez que l'appareil est enregistré dans la table `UserPush` de votre base de données
- Cherchez les erreurs de l'API Expo Push dans les logs du serveur OneUptime
- Confirmez que l'appareil a une connexion Internet active et que les notifications sont autorisées
- Consultez **Paramètres utilisateur > Méthodes de notification > Notifications push** : un appareil marqué **Ne reçoit pas de notifications** a cessé de les recevoir et doit être réenregistré (voir ci-dessous)

### Pas d'interrupteur Critical Alerts dans les réglages iOS

- Mettez à jour OneUptime On-Call depuis l'App Store. Les versions antérieures à 1.5.0 ont été compilées sans l'entitlement d'alertes critiques d'Apple, et iOS n'affiche aucun interrupteur Critical Alerts pour elles
- Activez **Settings > Notifications > Critical On-Call Alerts** dans l'application. iOS n'ajoute l'interrupteur à ses propres réglages qu'après que l'application a demandé l'autorisation, et l'application la demande quand ce réglage est activé
- Supprimer puis rajouter des règles de notification d'astreinte ou des appareils push n'y change rien. Le réglage appartient à l'application sur l'appareil, pas à une règle

### Les alertes critiques n'outrepassent pas le mode silencieux

- Vérifiez que l'interrupteur est activé pour **cet** appareil – le réglage est propre à chaque appareil, et une réinstallation ou un nouveau téléphone configuré de zéro crée un nouvel enregistrement d'appareil (un téléphone configuré à partir d'une sauvegarde de l'ancien reprend l'enregistrement de l'ancien téléphone dès que celui-ci ne reçoit plus de notifications, avec le réglage qu'avait l'application)
- Vérifiez la règle d'astreinte de cette gravité sous **Paramètres utilisateur > Comment me joindre** : une règle push réglée sur « Standard » suit les réglages sonores du téléphone, quel que soit l'interrupteur de l'appareil
- **iOS** : confirmez que la compilation porte l'entitlement d'alertes critiques d'Apple (voir ci-dessus), et que Critical Alerts est autorisé sous iOS Settings > Notifications > OneUptime On-Call
- **Android** : mettez OneUptime On-Call à jour. Jusqu'à la version 1.8.0, une alerte critique reste silencieuse sur un téléphone en vibreur ou en silencieux, quels que soient les réglages de l'application
- **Samsung** : laissez le téléphone sur Son. Sur Vibreur et sur Muet, il ne joue aucun son de notification, quels que soient les réglages de l'application ; Ne pas déranger, ou un mode comme Sommeil, garde la nuit calme et laisse sonner les alertes
- **Android** : confirmez que l'application a l'accès à Ne pas déranger sous Settings > Notifications > Do Not Disturb access, et que les alarmes sont autorisées dans Ne pas déranger et dans chaque mode qui l'active
- **Android** : si vous avez choisi un son d'alarme, le canal de notification propre à ce son doit lui aussi être autorisé à outrepasser Ne pas déranger ; l'écran Alarm Sound de l'application indique quand ce n'est pas le cas
- L'écran de réglages indique lequel de ces éléments manque ; il relit l'état actuel auprès du système plutôt que de se fier à ce que l'application a demandé en dernier, et indique au serveur ce qu'il trouve

### Push marqués « non livrés »

Qu'Expo accepte un push ne signifie pas qu'il a atteint l'appareil : Apple ou Google peuvent encore le refuser. OneUptime lit l'accusé de livraison de chaque push mobile environ 15 minutes après l'envoi, via le relais push lorsque `EXPO_ACCESS_TOKEN` n'est pas défini. Quand l'accusé signale une erreur, le journal des push et la chronologie d'astreinte de l'alerte passent de envoyé à **Push notification not delivered**, avec le code d'erreur d'Expo :

- `DeviceNotRegistered` : l'application mobile a été supprimée de l'appareil, ou son jeton push n'est plus valide. Voir la section suivante.
- `MessageRateExceeded` : trop de notifications ont été envoyées à l'appareil en peu de temps. Les push suivants vers lui sont envoyés normalement.
- `MessageTooBig` : la notification dépassait la taille acceptée par les services push. OneUptime raccourcit les notifications pour qu'elles tiennent, cela ne devrait donc pas arriver ; signalez-le si c'est le cas.
- `InvalidCredentials` ou `MismatchSenderId` : les identifiants push du projet Expo qui a envoyé le push ne sont pas valides. Avec `EXPO_ACCESS_TOKEN`, vérifiez les identifiants push de votre projet Expo ; avec le relais par défaut, contactez le support de OneUptime. Tout push vers ce type de téléphone échoue alors : l'Admin Dashboard indique donc aussi que le push échoue.

Quand Expo refuse un push d'emblée, le journal des push en donne la raison immédiatement. Via le relais push aussi : le relais transmet le code d'erreur d'Expo au lieu de répondre par une erreur serveur.

### Erreurs « DeviceNotRegistered » dans les logs

Expo signale `DeviceNotRegistered` lorsque l'application mobile a été supprimée de l'appareil ou que le jeton push de l'appareil n'est plus valide. Il l'indique généralement dans l'accusé de livraison d'un push, que OneUptime lit environ 15 minutes après le push, et refuse parfois le push d'emblée. Dans les deux cas, OneUptime cesse d'envoyer à cet appareil. Il est marqué comme ne recevant plus de notifications plutôt que supprimé, ses règles de notification restent donc, et le journal des push et la chronologie d'astreinte de l'alerte qui n'est pas arrivée en donnent la raison. **Paramètres utilisateur > Méthodes de notification > Notifications push** l'affiche comme **Ne reçoit pas de notifications**. Les autres appareils et méthodes de notification de son propriétaire sont toujours alertés.

Pour récupérer l'appareil, ouvrez-y l'application mobile en étant connecté. L'application se réenregistre, ce qui renouvelle son jeton push auprès d'Expo, et l'appareil reçoit de nouveau les notifications avec ses règles. Si l'application a été supprimée, réinstallez-la et connectez-vous. Un accusé pour un push envoyé avant le réenregistrement de l'application ne marque pas l'appareil. Quand une application mobile à jour est configurée sur un nouveau téléphone à partir d'une sauvegarde de l'ancien, elle communique à OneUptime le jeton push qu'elle avait auparavant ; si l'appareil de l'ancien téléphone ne reçoit plus de notifications, le nouveau téléphone le reprend avec ses règles.

Via le relais push (sans `EXPO_ACCESS_TOKEN`), cela fonctionne de la même façon : le relais signale `DeviceNotRegistered` lorsqu'il envoie un push, et lit les accusés de livraison que votre instance lui demande.

Si rien de tout cela n'aide, écrivez-nous à [hello@oneuptime.com](mailto:hello@oneuptime.com) avec les erreurs de vos logs OneUptime.

### L'Admin Dashboard indique que le push échoue

L'Admin Dashboard indique que le push échoue quand les notifications push du serveur ne partent plus : le relais push, Expo Push ou Web Push les a refusées, ou n'a pas pu être joint. Il l'indique aussi quand un accusé de livraison dit qu'Apple ou Google a refusé les identifiants push, bien qu'Expo continue d'accepter les push. Il indique depuis quand, et ce qui a été répondu ou ce qu'il faut faire. Un push refusé par un seul appareil, par exemple vers une app désinstallée, ne compte pas. Dès qu'un push repart, le push est indiqué comme fonctionnant ; après des identifiants refusés, seulement quand un accusé dit qu'un push vers ce type de téléphone, iPhone ou Android, a été livré, environ 15 minutes après son envoi. Envoyez une notification push de test pour le vérifier.

## Push en réseau isolé avec UnifiedPush

Le Web Push des navigateurs (VAPID) passe toujours par les serveurs push cloud des éditeurs de navigateurs (`fcm.googleapis.com`, `push.services.mozilla.com`, `web.push.apple.com` et `notify.windows.com`) : il n'est donc pas isolé du réseau.

Un téléphone Android sans Google Play Services, ou sur un réseau sans accès à Internet, peut recevoir ses alertes par [UnifiedPush](https://unifiedpush.org). Une application de push sur le téléphone, comme [ntfy](https://docs.ntfy.sh), fait le travail du service push de Google : elle reste connectée à un serveur de push que vous exploitez, et OneUptime envoie les alertes à ce serveur. Le téléphone a besoin d'une version de OneUptime On-Call plus récente que 1.8.0.

:::steps
1. Faites tourner un serveur de push, par exemple un `ntfy` auto-hébergé, que OneUptime et les téléphones peuvent joindre. Indiquez votre serveur OneUptime dans son `visitor-request-limit-exempt-hosts`, pour qu'il accepte beaucoup d'alertes à la fois.
2. Si l'accès à votre serveur `ntfy` est restreint, laissez tout le monde écrire dans les sujets qu'il utilise pour UnifiedPush : `ntfy access '*' 'up*' write-only`. Ajoutez un utilisateur pour les téléphones, qui peut les lire : `ntfy user add phones` et `ntfy access phones 'up*' read-only`.
3. Si le serveur de push a une adresse privée, autorisez OneUptime à lui envoyer : `webhooks.allowPrivateNetwork: true` dans Helm ou `ALLOW_PRIVATE_NETWORK_WEBHOOKS=true` dans Docker Compose. Si son certificat vient de votre propre autorité de certification, définissez aussi `ssl.trustedCaBundle` ou `TRUSTED_CA_CERTIFICATES_FILE`.
4. Sur chaque téléphone, installez l'application `ntfy` et ouvrez-la une fois. Dans ses paramètres, définissez votre serveur comme serveur par défaut, et ajoutez l'utilisateur si l'accès est restreint. Désactivez l'optimisation de la batterie pour l'application.
5. Installez OneUptime On-Call, connectez-vous et autorisez les notifications. Sur un téléphone sans le service push de Google, l'application s'enregistre d'elle-même auprès de l'application de push. Un téléphone qui a le service push de Google mais ne peut pas le joindre a besoin de l'application compilée sans Google : `EXPO_ANDROID_DEGOOGLED=true`, voir `packages/MobileApp/RELEASING.md`.
6. Fermez l'application et envoyez un test au téléphone avec **Notification de test**, sous **Paramètres utilisateur > Méthodes de notification > Notifications push**.
:::

Les alertes s'affichent et sonnent comme par Google, avec les alertes critiques et avec des boutons pour prendre en compte et escalader. Un serveur OneUptime jusqu'à la version 19.0.0 les envoie comme des notifications ordinaires, sans les boutons. Après un redémarrage, un téléphone ne reçoit aucune alerte tant qu'il n'a pas été déverrouillé une première fois.

Chaque alerte est chiffrée pour le téléphone auquel elle est destinée (RFC 8291, `aes128gcm`) : ni le serveur de push ni l'application de push ne peuvent la lire. OneUptime n'envoie pas de clé VAPID, et un serveur de push qui en exige une ne peut pas être utilisé.

Si le serveur de push répond HTTP `404` ou `410`, OneUptime marque l'appareil comme ne recevant plus de notifications et garde ses règles d'astreinte. Si l'application de push est supprimée ou met fin à l'enregistrement du téléphone, le téléphone affiche une notification disant que les alertes ne lui parviennent plus et ce qu'il faut faire.

Là où les environnements d'exécution mobiles multiplateformes sont totalement interdits, associez les [canaux de notification personnalisés](/docs/self-hosted/custom-notification-channels#transport-par-courtier-mqtt) de l'édition Enterprise, via MQTT, au [modèle Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion) en pur Kotlin, ou utilisez une [passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway) interne.

## Étapes suivantes

:::cards
- [Applications mobiles](/docs/mobile-desktop-apps/index): Installer l'application OneUptime On-Call et se connecter.
- [Dépannage de l'application mobile](/docs/mobile-desktop-apps/faq-troubleshooting): Résoudre les problèmes de connexion et de notification sur le téléphone.
- [Règles d'escalade](/docs/on-call/escalation-rules): Décider qui est alerté, et quand.
- [Accès au réseau privé](/docs/self-hosted/private-network-access): Ce que votre serveur peut joindre sur votre propre réseau.
- [Métriques de distribution des notifications](/docs/self-hosted/notification-delivery-metrics): Compter les notifications push qu'Apple et Google acceptent, et celles qu'ils refusent.
:::
