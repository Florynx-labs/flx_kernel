<p align="center">
  <img src="https://raw.githubusercontent.com/Florynx-labs/flx_kernel/main/asset/flx-cover.png" alt="FLX Kernel — Florynx Labs" width="100%"/>
</p>

<p align="center">
  <strong>FLX Kernel</strong> — le noyau Rust de Florynx Labs pour FLX OS<br/>
  Un projet malien qui vise la portabilité, la sobriété et un usage généraliste
</p>

<p align="center">
  <a href="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml"><img src="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml/badge.svg" alt="CI"/></a>
  <img src="https://img.shields.io/badge/version-v0.3.0-blue?style=flat-square" alt="v0.3.0"/>
  <img src="https://img.shields.io/badge/validated-x86__64%20%2B%20QEMU-lightgrey?style=flat-square" alt="x86_64 validé sous QEMU"/>
  <img src="https://img.shields.io/badge/runtime-Rust_no__std-red?style=flat-square" alt="Rust no_std"/>
  <img src="https://img.shields.io/badge/license-Florynx%20custom-orange?style=flat-square" alt="Licence personnalisée Florynx"/>
</p>

**Florynx Labs veut construire le « Linux malien » : un système d’exploitation généraliste développé au Mali, écrit en Rust et pensé pour les besoins locaux comme internationaux.** FLX Kernel est un noyau original. Il n’est pas dérivé du noyau Linux et ne promet ni son ABI ni la compatibilité avec ses logiciels.

À long terme, le projet vise les ordinateurs modestes et systèmes embarqués, puis les postes de travail, serveurs et plusieurs architectures processeur. La portabilité, l’usage mémoire et les performances sont des objectifs à mesurer; le prototype actuel ne les a pas démontrés sur une vaste gamme de matériel.

## État du projet

**Version actuelle : 0.3.0 — prototype x86_64 en développement actif.** Le jalon visé est 0.5.0, défini par les [critères de sortie v0.5](../roadmap/v0.5-release-gates.md). Le numéro de version changera seulement après leur validation. Le noyau complet démarre avec UEFI sous QEMU/OVMF. Les chemins validés couvrent les interruptions, un allocateur de frames physiques, un heap à croissance bornée, les tables de pages x86_64, le préemptage de tâches noyau, la sauvegarde FPU de base, un smoke test ELF Ring 3, ainsi que les premiers pilotes PCI/VirtIO, FAT16 et réseau UDP.

Ce dépôt ne contient pas encore un système d’exploitation complet prêt pour le grand public ou la production :

- **x86_64** est la seule architecture avec un démarrage du noyau complet validé. Le chemin actuel utilise PIC/PIT ou x2APIC/IO-APIC selon le processeur et le succès du routage, un UART 16550 et un clavier/souris PS/2.
- **Essai sur PC :** suivre le [guide d’essai UEFI x86_64](hardware/pc-uefi-trial.md). Le framebuffer GOP générique sert de console logicielle; aucun pilote graphique natif Intel, AMD ou NVIDIA ni PC physique n’a été validé.
- **PCI et VirtIO :** parcours borné des capacités PCI, décodage des BAR, régions et notifications VirtIO-GPU modernes, et mappings MMIO non cacheables sont implémentés. QEMU valide la négociation VERSION_1, une file de contrôle de 64 entrées, un framebuffer segmenté de 1280×800, le dessin persistant `fill_rect`, la découverte des scanouts et une région source 800×600. `GET_DISPLAY_INFO` continue d’indiquer l’étendue de l’écran; cela ne change pas le timing du moniteur. `shutdown_gpu` réinitialise le périphérique avant de révoquer Bus Master et libérer les mappings. Les surfaces multiples et pilotes natifs Intel/AMD/NVIDIA restent à faire.
- **Stockage et réseau :** jusqu’à quatre instances VirtIO RNG, block et net indépendantes; accès MBR/FAT16 en lecture seule; état IPv4/ARP/UDP borné; deux sous-réseaux QEMU et réception TFTP déterministe. DHCP, sockets, systèmes de fichiers inscriptibles, MSI/MSI-X et isolation IOMMU restent absents.
- **Ring 3 :** une démonstration mono-tâche valide l’appel système `write`. ABI stable, sortie de processus, chargement multi-processus et reaping de production restent à construire.
- **AArch64 :** un smoke UEFI/QEMU autonome valide les vecteurs d’exception EL1, l’allocation/libération d’ASID matériel et le timer périodique via GICv3. Il utilise la découverte GIC par DTB quand le firmware l’expose; le firmware QEMU actuel ne publie pas cette entrée et le smoke annonce alors le profil QEMU virtuel utilisé. Le backend de tables de pages AArch64 contient map/translate/unmap 4 KiB et des contrôles W^X, mais n’est pas relié au noyau complet. L’entrée x86 utilise désormais le handoff et l’allocateur communs; il reste à créer l’entrée firmware AArch64 et à séparer son initialisation des chemins x86.
- **RISC-V :** un smoke S-mode séparé sous OpenSBI analyse les plages mémoire du DTB réel, interroge l’extension SBI Base et programme SBI TIME. Les plages DTB restent descriptives tant que les réservations firmware/noyau ne sont pas réconciliées. Ce smoke n’installe pas de répartiteur de traps et ne démarre pas le noyau FLX.
- **Ressources :** QEMU rapporte le temps de démarrage du noyau jusqu’à idle et la mémoire libre. CPU/RSS côté hôte et consommation énergétique sur appareils réels restent à mesurer.

La commande de smoke release ouvre une fenêtre QEMU visible :

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner -- --release --userspace-smoke
```

Le smoke CI est headless et vérifie les marqueurs UEFI, paging, heap et Ring 3. Le [guide de démarrage](../boot.md) décrit aussi les tests multi-architectures et leurs limites.

## Architecture et prochaines phases

FLX vise un **noyau monolithique modulaire**, avec des services isolés en espace utilisateur seulement lorsque l’IPC, les capacités et l’isolation matérielle seront prêts. Voir la [vue d’architecture](../architecture.md), la [conception du noyau hybride](../design/hybrid-kernel-architecture.md) et l’[état multi-architecture](../architecture/multiarch-implementation-status.md).

La [matrice de support matériel](../architecture/device-support-matrix.md) suit les cibles PC, serveur, mobile, automobile et RISC-V. Aujourd’hui, seul le noyau x86_64 complet est validé sous QEMU. Les téléphones et véhicules demandent des ports et pilotes propres aux cartes choisies.

La [vision produit](../vision.md), le [protocole de performance](../performance/benchmark-protocol.md) et les [critères v0.5](../roadmap/v0.5-release-gates.md) définissent les objectifs et les preuves attendues.

1. **Stabiliser les fondations** — terminer les cycles de vie mémoire et tâches, durcir les chemins d’erreur et établir des contrats testables pour les appels système et l’espace utilisateur.
2. **Mesurer avant d’optimiser** — publier des mesures reproductibles de latence, débit, mémoire et CPU; distinguer mesures hôte et QEMU.
3. **Porter proprement le noyau** — relier le handoff commun à une vraie entrée firmware AArch64 et séparer l’initialisation propre à chaque architecture. Garder RISC-V expérimental tant qu’un boot complet n’est pas validé.
4. **Étendre les pilotes** — préserver l’état DMA indépendant et la couverture QEMU VirtIO, puis ajouter les pilotes des PC et cartes AArch64 choisis. MSI/MSI-X et IOMMU sont des prérequis pour un modèle général de pilotes.
5. **Construire FLX OS** — processus isolés, ABI stable, VFS, stockage inscriptible, réseau général, outils de développement et environnement utilisateur.

« Fonctionner partout » signifie des contrats d’architecture explicites et des backends validés sur des configurations réelles. « Ne rien consommer » devient des budgets mesurables de mémoire de base, mémoire par processus, CPU au repos et en charge, et énergie; aucun logiciel n’utilise littéralement zéro ressource.

## Compiler et lancer

### Prérequis

- Rust stable et la cible `x86_64-unknown-none`;
- QEMU `qemu-system-x86_64` et le firmware OVMF (le runner le télécharge au besoin);
- `RUSTC_BOOTSTRAP=1` pour le build `bootloader` de ce dépôt.

```bash
rustup target add x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo build --package flx-kernel --target x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo run --package flx-runner -- --release
```

`cargo run --package flx-runner -- --release --no-run` construit l’image UEFI sans ouvrir QEMU. `--userspace-smoke` active le smoke Ring 3 et `--scheduler-linear` sélectionne le scheduler linéaire de référence.

### Tests et CI

```bash
cargo test --package flx-mm-tests
cargo test --package flx-mm-tests --features scheduler-linear
python3 -m unittest discover -s tools/tests -v
RUSTC_BOOTSTRAP=1 tools/ci/check_boot.sh 150
RUSTC_BOOTSTRAP=1 bash tools/ci/check_userspace_smoke.sh 150
```

Les tests Rust exercent les modèles mémoire et scheduler sur l’hôte; ils ne mesurent pas le matériel. Les tests Python protègent les contrats source et attentes CI. Les scripts shell CI ciblent Linux; sous Windows, utiliser le runner Cargo pour lancer QEMU.

## Arborescence du dépôt

- [`kernel/`](../../kernel/src) — noyau Rust `no_std`; seul le boot UEFI x86_64 est complet.
- [`tools/runner/`](../../tools/runner) — construction de l’image UEFI et lancement QEMU.
- [`tools/mm-tests/`](../../tools/mm-tests) et [`tools/tests/`](../../tools/tests) — validations hôte.
- [`docs/`](..) — documentation principale en anglais sur le projet, l’architecture, le matériel et les performances.
- [`docs/fr/`](README.md) — traductions françaises.
- [`benchmarks/results/`](../../benchmarks/results) — échantillons de benchmark disponibles.

## Licence et usage commercial

Les nouvelles distributions portant cette licence sont disponibles sous la [licence personnalisée Florynx](../../LICENSE). Les usages personnels, éducatifs et de recherche non commerciaux sont autorisés selon ses conditions. **Tout usage commercial de ces nouvelles distributions requiert un accord écrit signé avec Florynx Labs**, avec l’une des options annuelles suivantes : **450 000 USD par an** ou **4,5 % du bénéfice net attribuable à l’usage commercial de FLX Kernel**. La licence définit la base de calcul et les conditions de l’accord. Les versions et copies publiées auparavant sous MIT restent soumises aux droits accordés par leur licence d’origine; ce changement ne les révoque pas.

Cette licence restreint l’usage commercial sans accord payé : le projet est disponible en source, mais n’est pas distribué sous une licence open source approuvée par l’OSI. Les bibliothèques et composants tiers restent soumis à leurs licences respectives.

Copyright © 2026 Florynx Labs.
