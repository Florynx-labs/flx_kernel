# Téléphones mobiles de référence pour FLX

Le port mobile commence par deux cibles AArch64 documentées. Ce sont des appareils réels, pas des modèles QEMU; la carte QEMU `virt` sert aux tests d’architecture et ne reproduit pas les SoC ni périphériques des téléphones.

## Appareils de référence

| Génération | Référence | Plateforme | Notes de boot et développement |
|---|---|---|---|
| Ancienne | PINE64 PinePhone (Allwinner A64, Cortex-A53) | Allwinner A64 / sunxi | Démarrage d’abord sur microSD, révisions, schémas et datasheets publiés par PINE64. Utiliser une carte microSD dédiée aux essais. |
| Plus récente | PINE64 PinePhone Pro (Rockchip RK3399S, 2× Cortex-A72 + 4× Cortex-A53) | Rockchip RK3399S | L’ordre de boot dépend de la révision et du bootloader installé sur SPI/eMMC; la documentation décrit un boot temporaire sur microSD. Modèle arrêté en 2025; utiliser une unité déjà disponible ou reconditionnée. |

## Candidats par marque

Ces modèles Android élargissent la recherche; **aucun n’est un appareil FLX testé au boot**. Le nom commercial n’identifie pas un pilote : noter numéro exact, révision carte, SoC, firmware et état de déverrouillage. Commencer par une variante par famille SoC; ajouter une deuxième lorsque son Device Tree ou câblage diffère.

| Marque | Candidat plus ancien | Candidat plus récent | Famille / réserve principale |
|---|---|---|---|
| TECNO | CAMON 30 (Helio G99 Ultimate) | CAMON 30 Premier 5G (Dimensity 8200 Ultimate) | MediaTek; confirmer chaîne de boot, DTB fournisseur et firmware pour chaque SKU. |
| Samsung | Galaxy S10e Exynos international (Exynos 9820) | Galaxy S21 FE (SoC régional et déverrouillage à confirmer) | Variantes Exynos/Qualcomm exigent des profils séparés; disponibilité du déverrouillage variable. |
| OPPO | Find X3 Pro (Snapdragon 888) | Find X5 Pro (noter le SoC régional) | Qualcomm/MediaTek et politique boot OPPO varient selon modèle et marché; aucun pilote générique de marque. |
| Xiaomi / Redmi | Redmi Note 8 (Snapdragon 665) | Redmi Note 13 Pro 5G (noter le SoC régional) | Variantes Qualcomm/MediaTek et procédure de déverrouillage différentes; noter le code produit exact et le DT fournisseur. |
| itel | itel RS4 (Helio G99) | itel RS4 (référence actuelle jusqu’au choix d’un nouveau modèle distinct) | Transsion/MediaTek; confirmer compte, déverrouillage régional et firmware sur l’appareil. |
| Apple iPhone | Recherche seulement | Recherche seulement | Hors matrice supportée : la chaîne iPhone vérifie les composants signés Apple depuis une Boot ROM immuable; aucun chemin documenté pour démarrer FLX. |

L’ordre matériel conseillé reste PinePhone A64, puis PinePhone Pro si une unité existe. Pour Android, choisir un modèle documenté et déverrouillé par famille SoC après confirmation d’un chemin fournisseur récupérable. Cette liste est un carnet de recherche, pas une promesse de compatibilité.

## Ordre de bring-up

1. **Contrat de boot :** lire le handoff bootloader et valider le Device Tree avant d’accéder au matériel. FLX a un validateur FDT borné sans allocation et peut lire une propriété brute du premier nœud ayant le `compatible` demandé. Les cellules d’adresse/taille et l’entrée du noyau AArch64 de production ne sont pas encore traitées.
2. **Correspondance pilote unifiée :** le catalogue sans allocation associe ID PCI et chaînes `compatible` Device Tree au même format d’enregistrement. Cela ne fournit pas acquisition des ressources, IRQ, mappings MMIO ni isolation DMA.
3. **Cœur ARM64 :** entrée EL1 sûre, stacks, série précoce, GICv2, Generic Timer, masquage IRQ, MMU/tables de pages, attributs cache et carte mémoire AArch64.
4. **Services carte :** lire CPU, RAM, UART, contrôleur IRQ et timer dans le Device Tree; ajouter horloge/reset, pinctrl, régulateur et PMIC propres à chaque carte.
5. **Environnement téléphone :** boot microSD, écran/tactile, stockage, USB, Wi-Fi/Bluetooth, audio, batterie/recharge, capteurs thermiques et suspend/resume.
6. **Téléphonie et accélérateurs :** transport/modem et protocoles, caméra et GPU seulement après identification exacte de puce/révision et firmware requis.

Un « noyau complet » sur téléphone exige un boot FLX reproductible et des chemins CPU, IRQ, mémoire, stockage, écran/tactile, entrée, alimentation/thermique et récupération validés. Appels cellulaires, caméra, 3D et suspend doivent rester indiqués non supportés avant leurs pilotes et essais matériels. Le modem est un sous-système distinct : démarrer CPU/carte ne fournit pas la téléphonie.

## Limites de QEMU

`qemu-system-aarch64 -machine virt` sert au CPU, timer/GIC générique, handoff et VirtIO; ce n’est pas une émulation de PinePhone. Il faudrait que QEMU modélise le SoC, le câblage carte et les périphériques exacts. Le noyau FLX complet démarre aujourd’hui uniquement sur x86_64; l’image UEFI AArch64 reste un smoke EL1/GIC/timer/ASID autonome.
