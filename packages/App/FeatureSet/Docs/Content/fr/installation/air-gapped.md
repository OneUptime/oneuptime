# Installation isolée (air-gapped)

Installez OneUptime sur un cluster Kubernetes qui n'a aucune route vers Internet, ou sur un serveur dédié avec [Docker Compose](#docker-compose). Vous faites passer de l'autre côté les images d'une version et son chart Helm signé, vous faites pointer le chart vers votre propre registre et vous activez la licence de l'édition Enterprise hors ligne. Les images et le chart sont les mêmes que pour toute autre installation : il n'existe pas d'édition isolée distincte.

:::cards
- [Transférer la version](#transférer-la-version): Un seul script enregistre chaque image et le chart, puis les charge dans votre registre.
- [Installer depuis votre registre](#installer-depuis-votre-registre): Les valeurs qui font pointer le chart vers l'intérieur.
- [Activer la licence de l'édition Enterprise hors ligne](#activer-la-licence-de-lédition-enterprise-hors-ligne): Un jeton signé, vérifié au sein de l'installation.
- [Ce qui se connecte encore vers l'extérieur](#ce-qui-se-connecte-encore-vers-lextérieur): Chaque connexion restante, et ce qu'il faut utiliser à la place.
- [Docker Compose](#docker-compose): Installer et mettre à jour un seul serveur depuis un bundle, ou depuis votre propre registre.
:::

## Avant de commencer

- **Une machine connectée** qui atteint Internet, avec [Helm 3](https://helm.sh/docs/intro/install/) et l'un des outils `crane`, `skopeo` ou `docker` pour copier les images.
- **Un registre dans le réseau isolé** depuis lequel votre cluster récupère les images, et un secret de récupération Kubernetes pour ce registre s'il demande des identifiants.
- **Une machine dans le réseau isolé** qui atteint ce registre, avec le même outil d'images, ainsi que `helm` et `kubectl` pour le cluster.

## Transférer la version

:::steps
### Télécharger le script

Sur la machine connectée, téléchargez le script que sert chaque instance de OneUptime, OneUptime Cloud compris :

```bash
curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh
```

### Voir ce qu'exécute la version

```bash
bash air-gap.sh images --version 14.0.102
```

Elle télécharge le chart de la version et affiche chaque image qu'elle exécute : celles de OneUptime, et les images PostgreSQL, ClickHouse et Valkey que le chart déploie. Ajoutez `--values values.yaml` pour lister aussi les images de tout ce que vos valeurs activent, comme PgBouncer, vLLM ou les opérateurs de base de données, et `--edition enterprise` pour l'édition Enterprise.

### Vérifier les signatures

Tant que Sigstore est encore joignable, vérifiez que chaque image et le chart sont bien ceux que OneUptime a publiés : voir [Sécurité de la chaîne d'approvisionnement](/docs/self-hosted/supply-chain-security).

### Enregistrer le bundle

```bash
bash air-gap.sh save --version 14.0.102 --values values.yaml
```

Elle écrit le dossier `oneuptime-air-gap-14.0.102` : chaque image sous forme de fichier, le chart avec sa signature, `diagnose.sh`, qui vérifie l'installation une fois qu'elle tourne, et `SHA256SUMS`, une somme de contrôle pour chaque fichier. Elle enregistre des images `linux/amd64` ; ajoutez `--platform linux/arm64` pour un cluster Arm.

### Transférer le dossier

Copiez le dossier entier dans le réseau isolé, de la manière que votre réseau permet. Rien de ce qu'il contient n'a besoin d'Internet de l'autre côté.

### Le pousser dans votre registre

Sur la machine du réseau isolé :

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Elle vérifie d'abord chaque fichier par rapport à `SHA256SUMS` et s'arrête sans rien pousser si l'un d'eux diffère. Elle pousse ensuite chaque image dans votre registre avec le même nom et le même tag, et affiche les valeurs qui font pointer le chart vers lui. Ajoutez `--insecure` si `crane` ou `skopeo` doivent atteindre un registre dont ils ne reconnaissent pas le certificat.
:::

## Installer depuis votre registre

Ces valeurs déplacent chaque image vers votre registre avec un seul paramètre, `global.imageRegistry`, et désactivent chaque connexion que OneUptime établit de lui-même :

```yaml title="values.yaml"
global:
  imageRegistry: registry.example.com
image:
  tag: "14.0.102"
imagePullSecrets:
  - name: internal-registry
updateCheck:
  disabled: true
instanceCheckIn:
  disabled: true
dnsConfig:
  nameservers: []
probes:
  one:
    allowPrivateNetworkMonitors: true
    internetAccessCheckEnabled: false
webhooks:
  allowPrivateNetwork: true
```

| Paramètre | Ce qu'il fait |
| --- | --- |
| `global.imageRegistry` | Prend les images de OneUptime (dont celle du Runner, qu'exécutent aussi les Jobs kubectl du chart), ainsi que les images PostgreSQL, ClickHouse, Valkey, PgBouncer et vLLM, dans votre registre, sous les noms utilisés par `air-gap.sh push`. |
| `image.tag` | Fixe la version que vous avez transférée. |
| `imagePullSecrets` | Donne à chaque pod qu'exécute le chart le secret de récupération de votre registre. |
| `updateCheck.disabled` | Arrête la vérification quotidienne des nouvelles versions et des avis de sécurité auprès de l'API de GitHub. Voir [Vérifications de mise à jour et de sécurité](/docs/self-hosted/update-checks). |
| `instanceCheckIn.disabled` | Arrête le signalement quotidien à `oneuptime.com`, ainsi que la proposition, sur le formulaire d'inscription, d'en recevoir des e-mails sur les nouvelles versions. |
| `dnsConfig.nameservers` | Écarte les résolveurs publics sur lesquels les sondes se rabattent, pour que chaque résolution reste sur votre propre DNS. |
| `probes.one.internetAccessCheckEnabled` | Empêche la sonde de demander à des sites bien connus, comme `google.com`, si elle joint toujours Internet : elle signale chaque vérification en échec telle quelle. Sur une [sonde personnalisée](/docs/probe/custom-probe) dans le réseau isolé, définissez `PROBE_INTERNET_ACCESS_CHECK_ENABLED=false`. |
| `probes.one.allowPrivateNetworkMonitors`, `webhooks.allowPrivateNetwork` | Permet aux moniteurs et aux webhooks d'atteindre des adresses privées, ce que sont toutes les adresses du réseau isolé. Voir [Accès au réseau privé](/docs/self-hosted/private-network-access). |

Pour l'édition Enterprise, ajoutez `type: enterprise-edition` sous `image`. Installez ensuite depuis le chart du bundle :

```bash
helm install oneuptime oneuptime-air-gap-14.0.102/chart/oneuptime-14.0.102.tgz \
  --namespace oneuptime --create-namespace -f values.yaml
```

> [!NOTE]
> `global.imageRegistry` laisse telle quelle une image dont le nom inclut déjà un registre, comme `ghcr.io/cloudnative-pg/postgresql` de CloudNativePG. `air-gap.sh push` liste ces images : définissez la valeur qui nomme chacune d'elles, comme `postgresOperator.cnpg.imageName`, sur sa copie dans votre registre. Les opérateurs que le chart peut installer (KEDA, CloudNativePG et l'opérateur ClickHouse d'Altinity) prennent leur registre dans leurs propres valeurs.

## Activer la licence de l'édition Enterprise hors ligne

Une installation de l'édition Enterprise sans route vers l'extérieur s'active avec un jeton de licence signé au lieu d'une clé de licence. Un administrateur principal lit l'**ID d'instance** dans **Admin Dashboard > Paramètres > Licence**, et OneUptime émet un jeton pour cette instance. L'installation vérifie le jeton avec les clés de signature intégrées à la version et ne contacte jamais OneUptime. Voir [Activation hors ligne](/docs/self-hosted/enterprise#activation-hors-ligne-installations-isolées-du-réseau).

## Mettre à niveau

Les mises à niveau suivent le même chemin. Enregistrez le bundle de la version suivante avec `air-gap.sh save --version`, transférez-le, poussez-le, changez `image.tag`, et lisez les notes de cette version dans [Mise à niveau](/docs/installation/upgrading) avant d'exécuter `helm upgrade` avec le nouveau chart. Le chart exécute les migrations de base de données dans un job dédié, à l'intérieur de votre cluster.

## Docker Compose

Un serveur qui exécute OneUptime avec [Docker Compose](/docs/installation/docker-compose) reçoit chaque version dans un bundle qui lui est propre : chaque image qu'exécutent ses fichiers compose, dont celles des bases de données et des sauvegardes, et les fichiers de la version, qu'exécutent `npm start` et `npm run update`. Le même script l'enregistre sur la machine connectée et le charge sur le serveur. Sur la machine connectée, il lui faut git et un outil d'images, pas Helm ; le serveur a besoin de ce dont toute installation Docker Compose a besoin : Docker avec Docker Compose, git et Node.js.

:::steps
### Enregistrer la version

Sur la machine connectée :

```bash
bash air-gap.sh save --compose --version 14.0.102
```

Elle écrit le dossier `oneuptime-air-gap-14.0.102` : chaque image sous forme de fichier, les fichiers de la version sous forme d'un dépôt git qui ne contient que cette version, et `SHA256SUMS`. Ajoutez `--edition enterprise` pour l'édition Enterprise, et `--platform linux/arm64` pour un serveur Arm. `--source` prend les fichiers de la version dans votre propre copie du dépôt OneUptime au lieu de GitHub.

### Le transférer

Copiez le dossier entier sur le serveur, de la manière que votre réseau permet.

### L'installer

Sur le serveur :

```bash
bash air-gap.sh load --bundle oneuptime-air-gap-14.0.102 --install oneuptime
```

Elle vérifie d'abord chaque fichier par rapport à `SHA256SUMS`, et s'arrête sans rien changer si l'un d'eux diffère. Elle charge ensuite chaque image dans Docker sous le nom avec lequel les fichiers compose l'exécutent, extrait les fichiers de la version dans le nouveau dossier `oneuptime`, et écrit son `config.env`, avec `APP_TAG` défini sur la version. Définissez-y `HOST` et les paramètres ci-dessous, puis démarrez OneUptime : `cd oneuptime && npm start`.
:::

Ces paramètres de `config.env` désactivent chaque connexion que OneUptime établit de lui-même, comme le font les valeurs du chart ci-dessus :

```bash title="config.env"
DISABLE_UPDATE_CHECK=true
DISABLE_INSTANCE_CHECK_IN=true
GLOBAL_PROBE_1_INTERNET_ACCESS_CHECK_ENABLED=false
PROBE_ALLOW_PRIVATE_NETWORK_MONITORS=true
ALLOW_PRIVATE_NETWORK_WEBHOOKS=true
```

Les connexions qui restent sont celles de [Ce qui se connecte encore vers l'extérieur](#ce-qui-se-connecte-encore-vers-lextérieur). Leurs paramètres sont aussi dans `config.env` : `DISABLE_MCP_OAUTH_CLIENT_ID_METADATA_DOCUMENTS=true` pour la connexion MCP, `GLOBAL_PROBE_1_CERTIFICATE_REVOCATION_CHECK_ENABLED=false` pour les vérifications de révocation des certificats, et `CLAMAV_PRIVATE_MIRROR`, `CLAMAV_DISABLE_FRESHCLAM=true` ou `CLAMAV_HOST` pour ClamAV.

### Mettre à jour depuis un bundle

Enregistrez la version suivante de la même manière, transférez son dossier, et exécutez dans le dossier de l'installation :

```bash
ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update
```

Avant de changer quoi que ce soit, `npm run update` vérifie chaque fichier du bundle par rapport à `SHA256SUMS`, et que le bundle contient l'édition qu'exécute cette installation, pour le processeur de ce serveur. Il prend ensuite les fichiers de la version dans le bundle au lieu de GitHub, en passant par les vérifications de toute mise à jour : le garde-fou de version majeure, la sauvegarde et l'espace sur le disque. Il charge les images dans Docker avant que les fichiers ne changent, saute `docker compose pull`, définit `APP_TAG` sur la version et la démarre. Lisez d'abord les notes de la version dans [Mise à niveau](/docs/installation/upgrading), et avancez d'une version majeure à la fois, avec un bundle pour chacune. `npm run rollback` revient en arrière de la même manière, depuis le bundle de la version vers laquelle il revient : `ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.102 npm run rollback`.

Quand `npm run update` ne peut pas atteindre GitHub et n'a pas de bundle, il le dit, explique comment mettre à jour depuis un bundle, et ne change rien.

### Utiliser votre propre registre

Pour récupérer plutôt les images depuis un registre du réseau isolé, poussez-y le bundle, comme pour le chart :

```bash
bash air-gap.sh push --bundle oneuptime-air-gap-14.0.102 --registry registry.example.com
```

Définissez ensuite `IMAGE_REGISTRY` dans `config.env` sur le registre, tel que `push` l'affiche :

```bash title="config.env"
IMAGE_REGISTRY=registry.example.com
```

Docker Compose récupère alors chaque image depuis ce registre, celles des bases de données comprises, sous les noms que leur donne Docker Hub, comme `registry.example.com/oneuptime/app:14.0.102` et `registry.example.com/postgres:15`. `backup.sh`, `restore.sh` et la copie des sauvegardes hors du serveur y prennent aussi les leurs. Un registre avec un chemin, comme `registry.example.com:5000/oneuptime`, fonctionne de la même manière. Si la valeur est vide, les images viennent de Docker Hub.

Les fichiers de la version arrivent toujours dans son bundle : `ONEUPTIME_UPDATE_BUNDLE=<folder> npm run update` les y prend et charge aussi ses images sous les noms de votre registre, si bien que rien n'est récupéré. Avec un miroir du dépôt OneUptime dans le réseau isolé comme `origin` de l'installation, `npm run update` prend les fichiers dans le miroir et récupère les images depuis votre registre, une fois que vous y avez poussé la version.

## Ce qui se connecte encore vers l'extérieur

Avec les valeurs ci-dessus, OneUptime n'établit de lui-même aucune connexion hors de votre réseau. Ce qui reste ne se connecte vers l'extérieur que lorsque quelqu'un le configure ou l'utilise :

| Connexion | Quand | Dans le réseau isolé |
| --- | --- | --- |
| Notifications push de l'application mobile | Quelqu'un se connecte à l'application mobile OneUptime sur ce serveur : les notifications push passent par le relais push de OneUptime sur `oneuptime.com`, ou par Expo avec votre propre jeton. | Prévenez plutôt les gens par e-mail, par webhook ou par un serveur de chat de votre réseau. Voir [Notifications push](/docs/self-hosted/push-notifications). Sur un téléphone Android, l'application peut recevoir ses alertes par un serveur de push que vous exploitez : voir [Alerter les téléphones sans Google](/docs/self-hosted/push-notifications#push-en-réseau-isolé-avec-unifiedpush). Pour alerter sur mobile en réseau isolé, sans APNs/FCM, vous pouvez aussi publier directement sur un courtier MQTT interne avec les [canaux de notification personnalisés](/docs/self-hosted/custom-notification-channels#transport-par-courtier-mqtt) de l'édition Enterprise. Associez-les au [modèle Android MQTT On-Call Companion](https://github.com/OneUptime/oneuptime/tree/{{RELEASE_GIT_REF}}/Examples/android-mqtt-oncall-companion), auditable, sans GMS et en pur Kotlin, pour alerter sur des appareils Android gérés par MDM. |
| Vérifications DNSSEC des moniteurs DNS | Un moniteur DNS sans serveur DNS propre vérifie DNSSEC auprès de `8.8.8.8`. | Donnez à chaque moniteur DNS votre propre serveur DNS. |
| Moniteurs de domaine | Ils lisent les données d'enregistrement sur les serveurs RDAP des registres, trouvés via l'IANA. | N'utilisez pas de moniteurs de domaine. |
| Vérifications de révocation des certificats | Pour un moniteur d'une adresse `https`, la sonde demande à l'émetteur du certificat s'il l'a révoqué, à l'adresse que le certificat indique. | Gardez-les pour les certificats de votre propre autorité de certification, qui répond dans le réseau isolé. Pour ceux d'une autorité publique, définissez `probes.one.certificateRevocationCheckEnabled: false` : sinon, la sonde attend quelques secondes chaque émetteur qu'elle ne peut pas joindre. |
| Connexion MCP | Les métadonnées d'un client MCP qui les désigne par une adresse sont lues à cette adresse. | Définissez `mcpOAuth.disableClientIdMetadataDocuments: true`. |
| Certificats | L'installation commande un certificat à Let's Encrypt pour sa propre adresse quand vous activez `ssl.provision`, et pour le domaine propre d'une page de statut qui n'en a aucun de téléversé. | Servez sa propre adresse avec votre propre certificat, depuis `ssl.certificate.existingSecret` (voir [Utiliser votre propre certificat](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Public/oneuptime/docs/configuration.md#use-your-own-certificate)), et téléversez un certificat pour le domaine de chaque page de statut. Pour faire confiance aux autorités de certification PKI internes dans OneUptime, pour les sauvegardes et le stockage froid S3/Ceph/MinIO de ClickHouse ainsi que dans la passerelle vocale SIP sans désactiver la vérification TLS, configurez `ssl.trustedCaBundle` dans Helm ou `TRUSTED_CA_CERTIFICATES_FILE` dans Docker Compose. |
| Analyse antivirus | Avec `clamav.enabled`, le ClamAV du chart télécharge ses signatures depuis `database.clamav.net` au démarrage, et les tient à jour. | Faites pointer `clamav.privateMirror` vers un miroir interne de signatures CVD (avec `ssl.trustedCaBundle` pour les miroirs HTTPS à autorité de certification interne), définissez `clamav.disableFreshclam: true` avec des signatures préchargées dans `clamav.existingSignaturesPvc`, ou exécutez votre propre démon ClamAV et définissez `clamav.host` sur son adresse. Sur Docker Compose, définissez `CLAMAV_PRIVATE_MIRROR` ou `CLAMAV_DISABLE_FRESHCLAM=true`. |
| Intégrations | E-mail, SMS et appels, Slack et Microsoft Teams, modèles d'IA hébergés : chacun seulement une fois que vous l'avez configuré. | Utilisez votre propre serveur de messagerie, une [passerelle SMS et appels](/docs/self-hosted/sms-and-call-gateway) et un [modèle que vous exécutez](/docs/ai/llm-provider). |

[Connexions sortant de votre réseau](/docs/self-hosted/architecture#connexions-sortant-de-votre-réseau) liste chaque connexion qu'établit une installation auto-hébergée, avec la page de chacune.

## Dépannage

:::details push s'arrête avec "does not match SHA256SUMS"
Un fichier a changé pendant le transfert. Copiez de nouveau le dossier ; `push` ne pousse rien tant que tous les fichiers ne correspondent pas. `load` et `npm run update` s'arrêtent de la même manière, avant de charger une image ou de changer un fichier.
:::

:::details Les pods restent en ImagePullBackOff
Vérifiez que `imagePullSecrets` nomme un secret qui existe dans le namespace de la release, et que `kubectl describe pod` affiche une image de votre registre. Une image qui nomme encore un autre registre est une image que `global.imageRegistry` laisse telle qu'elle est écrite : voir la note sous [Installer depuis votre registre](#installer-depuis-votre-registre).
:::

:::details Autre chose ne fonctionne pas
Exécutez le `diagnose.sh` du bundle sur un ordinateur dont le `kubectl` atteint le cluster : `bash oneuptime-air-gap-14.0.102/diagnose.sh --namespace oneuptime`. Il vérifie les pods, les bases de données et l'adresse que les gens ouvrent, et indique ce qu'il faut corriger. Voir [Vérifier votre installation](/docs/installation/kubernetes#vérifier-votre-installation).
:::

## Étapes suivantes

:::cards
- [Sécurité de la chaîne d'approvisionnement](/docs/self-hosted/supply-chain-security): Vérifiez chaque image et le chart avant qu'ils ne passent de l'autre côté.
- [Guide de durcissement](/docs/self-hosted/hardening): Verrouillez l'installation pour un réseau réglementé.
- [Correspondance des contrôles NIST SP 800-53](/docs/self-hosted/nist-800-53): Ce que couvre OneUptime, et ce qui reste de votre ressort.
- [Édition Enterprise](/docs/self-hosted/enterprise): Éditions, licences et activation hors ligne.
:::
