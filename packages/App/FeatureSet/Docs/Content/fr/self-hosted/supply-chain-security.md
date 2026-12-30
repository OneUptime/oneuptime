# Sécurité de la chaîne d'approvisionnement

Vérifiez ce que vous installez avant qu'il ne s'exécute : chaque version de OneUptime signe ses images et son chart Helm, et publie ce que contient chaque image et les vulnérabilités qu'on y connaît. Vérifiez-les sur une machine qui atteint Internet, avant que quoi que ce soit ne passe dans un réseau isolé.

:::cards
- [Signatures des images](#vérifier-la-signature-dune-image): Sigstore cosign, lié au flux de travail de publication de OneUptime.
- [Signature du chart](#vérifier-la-signature-du-chart): La clé de OneUptime, vérifiée avec `helm verify`.
- [SBOM et provenance](#lire-le-sbom-et-la-provenance-dune-image): Ce que contient chaque image, et comment elle a été construite.
- [Rapports de vulnérabilités](#rapports-de-vulnérabilités): Ce qui était connu dans chaque image le jour de sa publication.
:::

## Ce que publie chaque version

| Quoi | Où | Comment le vérifier |
| --- | --- | --- |
| Une signature pour chaque image, Community et édition Enterprise, sur Docker Hub et sur le GitHub Container Registry | À côté de chaque image dans le registre | `cosign verify` |
| Le chart Helm, signé avec la clé de OneUptime | Le dépôt du chart, avec son fichier `.prov` | `helm verify` |
| Une attestation SBOM SPDX et de provenance SLSA sur chaque image | Dans le manifeste de chaque image, dans le registre | `docker buildx imagetools inspect` |
| Un SBOM CycloneDX pour chaque image et chaque architecture | La version sur [GitHub](https://github.com/OneUptime/oneuptime/releases) | Le lire, ou le charger dans un outil comme Dependency-Track |
| Un rapport de vulnérabilités Grype pour chacun de ces SBOM, et un résumé par gravité | La version sur GitHub | Le lire |

## Vérifier la signature d'une image

Chaque image est signée avec [cosign](https://docs.sigstore.dev/cosign/system_config/installation/), sans clé : le certificat de signature nomme le flux de travail de publication de OneUptime, dont GitHub se porte garant, et la signature est inscrite dans le journal de transparence public de Sigstore. Il n'y a aucune clé à télécharger.

```bash
cosign verify docker.io/oneuptime/app:14.0.102 \
  --certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Elle affiche la signature vérifiée et se termine avec `0` ; toute autre image, ou une image modifiée après sa signature, échoue. La même commande vérifie `ghcr.io/oneuptime/app`, les tags `enterprise-14.0.102` de l'édition Enterprise et toutes les autres images. L'image de chaque plateforme est signée, tout comme l'index multiplateforme, si bien qu'une image enregistrée pour une seule plateforme, comme `air-gap.sh save` les enregistre, se vérifie aussi par son digest.

## Vérifier la signature du chart

Chaque version signe le chart avec la clé de OneUptime, dont l'empreinte est `83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`.

:::steps
### Importer la clé

```bash
curl -fsSL https://keybase.io/oneuptime/pgp_keys.asc | gpg --import
gpg --export > oneuptime-keyring.gpg
```

Vérifiez que `gpg --list-keys` affiche l'empreinte ci-dessus.

### Vérifier le chart

`air-gap.sh save` garde le chart et son fichier `.prov` côte à côte dans le dossier `chart` du bundle :

```bash
helm verify oneuptime-14.0.102.tgz --keyring oneuptime-keyring.gpg
```

Elle affiche la clé de signature et l'empreinte du chart, et échoue si le chart a été modifié.
:::

## Lire le SBOM et la provenance d'une image

Chaque image porte un SBOM SPDX et une attestation de provenance SLSA, écrits lors de sa construction :

```bash
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .SBOM }}'
docker buildx imagetools inspect docker.io/oneuptime/app:14.0.102 --format '{{ json .Provenance }}'
```

Chaque version sur GitHub joint aussi un SBOM CycloneDX pour chaque image et chaque architecture, nommé comme `app-14.0.102-linux-amd64.cdx.json`, pour que vous puissiez lire ce que contient une image sans atteindre de registre.

## Rapports de vulnérabilités

Chaque version sur GitHub joint un rapport Grype pour chaque SBOM CycloneDX, nommé comme `app-14.0.102-linux-amd64.grype.json`, et `vulnerability-summary.md`, qui compte les résultats de chaque image par gravité. Ils montrent ce qui était connu le jour où la version a été publiée. Pour voir ce qui est connu aujourd'hui, analysez de nouveau le même SBOM avec votre propre scanner, par exemple :

```bash
grype sbom:app-14.0.102-linux-amd64.cdx.json
```

Les correctifs de sécurité sont livrés dans de nouvelles versions. OneUptime publie ses avis sur [GitHub](https://github.com/OneUptime/oneuptime/security/advisories), et la [vérification de mise à jour](/docs/self-hosted/update-checks) prévient vos administrateurs principaux quand l'un d'eux concerne la version que vous exécutez.

Une analyse de l'image `oneuptime/browser-runner` peut aussi signaler des vulnérabilités qu'un Firefox ou un Chromium plus récent corrige. Les [moniteurs synthétiques](/docs/monitor/synthetic-monitor) s'exécutent dans ces navigateurs, qui viennent avec Playwright : OneUptime ne peut en livrer un plus récent qu'une fois que Playwright l'a, souvent des semaines après que Mozilla ou Google ont publié le leur, et le fait alors dans sa version suivante. Les navigateurs n'ouvrent que ce que vos propres moniteurs synthétiques visitent. Sur Kubernetes, une sonde sans moniteur synthétique peut se passer de l'image : mettez `probes.<name>.browserRunner.enabled` sur `false` dans vos valeurs Helm.

## Vérifier un bundle après son transfert

`air-gap.sh push` vérifie chaque fichier d'un bundle par rapport à son `SHA256SUMS` avant de pousser quoi que ce soit, si bien qu'un fichier modifié pendant le transfert est détecté. Pour vérifier à la main :

```bash
cd oneuptime-air-gap-14.0.102 && sha256sum --check SHA256SUMS
```

## Étapes suivantes

:::cards
- [Installation isolée (air-gapped)](/docs/installation/air-gapped): Faites passer une version dans un réseau sans Internet.
- [Guide de durcissement](/docs/self-hosted/hardening): Verrouillez l'installation pour un réseau réglementé.
- [Correspondance des contrôles NIST SP 800-53](/docs/self-hosted/nist-800-53): Ce que couvre OneUptime, et ce qui reste de votre ressort.
:::
