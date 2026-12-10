<p align="center">
  <img src="https://raw.githubusercontent.com/Florynx-labs/flx_kernel/main/asset/flx-cover.png" alt="FLX Kernel — Florynx Labs" width="100%"/>
</p>

<p align="center">
  <strong>FLX Kernel</strong> — le noyau Rust de Florynx Labs pour bâtir FLX OS<br/>
  Un projet malien, conçu pour devenir portable, frugal et généraliste
</p>

<p align="center">
  <a href="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml"><img src="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml/badge.svg" alt="CI"/></a>
  <img src="https://img.shields.io/badge/version-v0.3.0-blue?style=flat-square" alt="v0.3.0"/>
  <img src="https://img.shields.io/badge/validated-x86__64%20%2B%20QEMU-lightgrey?style=flat-square" alt="x86_64 validated in QEMU"/>
  <img src="https://img.shields.io/badge/runtime-Rust_no__std-red?style=flat-square" alt="Rust no_std"/>
  <img src="https://img.shields.io/badge/license-Florynx%20custom-orange?style=flat-square" alt="Florynx custom license"/>
</p>

**L’ambition de Florynx Labs est de construire le « Linux malien » : un système d’exploitation généraliste conçu au Mali, écrit en Rust et adapté aux besoins du pays comme aux usages internationaux.** FLX Kernel est un nouveau noyau; il n’est ni un dérivé du noyau Linux ni une promesse de compatibilité avec Linux.

Nous voulons qu’il puisse évoluer des ordinateurs modestes et systèmes embarqués vers les postes de travail et serveurs, puis vers plusieurs architectures. La portabilité, la consommation mémoire et les performances sont des objectifs à mesurer. Le prototype actuel ne les a pas encore démontrés sur une large gamme de matériel.

## État du projet

**Version actuelle : 0.3.0 — prototype x86_64 en développement actif.** Le jalon visé est 0.5.0, avec des critères de sortie explicites dans la [roadmap v0.5](docs/roadmap/v0.5-release-gates.md); le numéro de version ne changera qu’après validation de ces critères. Le noyau démarre avec UEFI sous QEMU/OVMF. Le chemin validé comprend les interruptions, un allocateur de frames, un heap à croissance bornée, des tables de pages x86_64, le préemptage de tâches kernel, la sauvegarde FPU de base, un smoke test ELF Ring 3 et un premier chemin de pilotes PCI/VirtIO avec stockage FAT16 et réseau UDP minimal.

Le dépôt ne contient pas encore un système d’exploitation complet prêt pour des utilisateurs ou une production. En particulier :

- **x86_64** est le seul démarrage complet du noyau validé. Le chemin matériel actuel utilise PIC/PIT ou x2APIC/IO-APIC selon les capacités CPU et les routes réussies, UART 16550, clavier PS/2 et souris PS/2 (IRQ12, événements relatifs en file bornée).
- **Essai PC réel** : une procédure de démarrage UEFI depuis une clé de test est disponible dans le [guide d’essai matériel](docs/hardware/pc-uefi-trial.md). Le framebuffer GOP sert de console logicielle; aucun GPU Intel/AMD/NVIDIA n’est directement piloté, et aucune machine physique n’est encore validée.
- PCI x86_64 détecte les fonctions, suit les ponts, décode en lecture les BAR 32/64 bits et parcourt maintenant la liste conventionnelle des capacités PCI dans un tampon borné, en rejetant les pointeurs mal alignés, hors plage, cycliques ou les identifiants invalides. Le dernier démarrage QEMU a parcouru 12 capacités sans liste malformée; le VirtIO-GPU expose quatre régions MMIO modernes décodées et sa capacité PCI-config indirecte. Les offsets du common config, la validation des adresses de registres et la sélection de fonctionnalités demandées/offertes sont modélisés et testés; les adresses de notification de file sont calculées avec vérification des bornes et de l’alignement. Une fenêtre MMIO x86_64 bornée mappe les BAR en pages cache-disabled, avec rollback et libération suivis. QEMU négocie `VERSION_1`, configure la file de contrôle 0 (64 entrées), crée une ressource 2D 1280×800 et attache le framebuffer segmenté. Le framebuffer et la file restent actifs après l’initialisation; `fill_rect` valide les bornes, met à jour les pixels ARGB et transmet/flush le rectangle. `active_scanouts` lit les 16 entrées de GET_DISPLAY_INFO et conserve les sorties actives avec dimensions valides. `set_scanout_region` ajuste le rectangle source visible dans la ressource préallouée; QEMU a accepté 800×600, puis un dessin dans cette région. GET_DISPLAY_INFO continue de décrire le scanout de l’écran (1280×800 sous cette configuration), pas les dimensions du rectangle source. `shutdown_gpu` réinitialise le transport avant de désactiver le Bus Master et libérer les mappings. Le pilote reste ciblé sur VirtIO-GPU QEMU; surfaces multiples, vrai changement de timing écran, arbitre graphique et pilotes Intel/AMD/NVIDIA restent à construire. MSI/MSI-X aussi. Le registre statique associe les identifiants VirtIO legacy RNG, block et réseau aux pilotes et sait copier tous les candidats dans un buffer borné, en signalant le total même si la liste est tronquée. RNG, block et net initialisent chacun jusqu’à quatre instances avec état et arènes DMA isolés; un rollback désactive les périphériques déjà attachés si l’attachement du lot échoue. La pile IPv4/UDP possède un état borné isolé par interface; le smoke QEMU valide deux NICs sur des sous-réseaux distincts. Bus Master est activé seulement après validation de chaque zone DMA. Le block lit de 1 à 8 secteurs par requête; un lecteur FAT16 prototype lit les fichiers 8.3 du répertoire racine. Chaque interface Ethernet expose RX/TX par polling. La pile réseau minimale gère ARP, IPv4 et UDP avec caches/files bornés. Les tests host valident le protocole et l’interface. Avec le réseau user-mode de QEMU (10.0.2.0/24), le smoke valide ARP vers la passerelle 10.0.2.2, deux transmissions TX et la réception UDP d’un bloc TFTP déterministe; une seconde NIC valide également une transmission indépendante. DHCP, sockets et isolation IOMMU restent à construire.
- **Ring 3** est une démonstration à tâche unique. Le syscall `write` est validé; l’ABI syscall, la sortie de processus, le chargement multi-processus et le reaper ne sont pas prêts pour la production.
- **AArch64 / mobiles** : le smoke UEFI séparé passe sous QEMU `virt` avec exception EL1 contrôlée et timer GICv3 périodique. Le parseur FDT valide les blocs et recherche les propriétés `compatible`; le nouveau catalogue de pilotes associe désormais les identifiants PCI et Device Tree au même format d’enregistrement. PinePhone A64 et PinePhone Pro restent les cartes de bring-up; TECNO, Samsung, OPPO, Xiaomi/Redmi et itel sont dans la file de recherche par SoC. Apple iPhone reste hors support, son démarrage étant lié à la chaîne de confiance Apple. Aucun pilote de téléphone n’est encore intégré et le check du noyau complet AArch64 échoue toujours sur l’entrée et l’initialisation x86. Détails et modèles candidats dans le [plan téléphone](docs/hardware/mobile-reference-targets.md).
- **RISC-V** : un smoke S-mode séparé passe sous QEMU `virt`/OpenSBI et vérifie le handoff, la console SBI et l’appel SBI TIME. Il n’installe pas de trap handler et ne démarre pas le noyau FLX complet.
- **Le VFS complet, DHCP, sockets et SMP** restent à construire. Le framework commun des pilotes valide des plages de ressources, réserve leurs chevauchements de façon transactionnelle et impose une séquence découverte→correspondance→validation→probe→actif; cette couche est testée, mais les pilotes existants ne sont pas encore tous migrés vers elle et elle ne fournit pas d’IOMMU/DMA isolé. La MADT ACPI, la sonde IO-APIC et l’IPI local x2APIC/EOI sont validés sous QEMU; PIT et IRQ PS/2 ont des routes IO-APIC dédiées avec repli PIC si l’activation échoue. Le dernier boot release a programmé les routes PIT, clavier GSI 1/vector 0x51 et souris GSI 12/vector 0x52; une touche injectée dans QEMU a été réémise sur le port série et le mouvement de souris a fait passer le compteur IO-APIC IRQ12 de 2 à 284. Le pilote VirtIO réseau fournit une interface IPv4/ARP/UDP minimale sans allocation : résolution de voisin, routage local/passerelle, file UDP bornée et statistiques. Le smoke QEMU user-mode valide ARP, deux transmissions TX et la réception UDP via le service TFTP intégré. Le pilote RNG prouve le chemin d’attachement PCI mais ne fournit pas encore une API d’entropie cryptographique au reste du système.
- **La frugalité n’est pas encore qualifiée** : le boot QEMU fournit une mesure du temps noyau→idle et de la mémoire libre; il manque le CPU/RSS côté hôte et des mesures sur matériel modeste.

Le smoke test release de référence :

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner -- --release --userspace-smoke
```

Il démarre QEMU avec la fenêtre visible. Le test CI headless vérifie les marqueurs UEFI, paging, heap et Ring 3.

Dernière validation QEMU release (x86_64, 6 décembre 2026, version 0.3.0) : démarrage UEFI et idle atteints; MADT ACPI (1 CPU, 1 I/O APIC, 5 overrides IRQ), sonde IO-APIC (24 entrées), x2APIC self-IPI/EOI, timer local calibré, PIT routé GSI 2/vector 0x50, clavier GSI 1/vector 0x51 et souris GSI 12/vector 0x52. Le scheduler préemptif, la sauvegarde FPU, le reaping des tâches, les deux instances VirtIO RNG/block/net, la lecture FAT16, paging, les piles IPv4 sur deux sous-réseaux et les réponses UDP TFTP déterministes passent aussi. Le parseur MADT rejette maintenant les longueurs de structures incohérentes et les bits réservés d’overrides IRQ. Le framebuffer GOP logiciel vérifie ses multiplications d’adresse et les limites de pixel selon le format reçu du firmware. Dernier échantillon de cette VM de 512 MiB : 692 031 µs entre entrée noyau et idle (TSC estimé à 3 228 332 210 Hz par calibration PIT), 498 MiB libres (127 649 / 130 804 frames); l’idle attend avec HLT. Les durées QEMU varient selon le lancement et les périphériques attachés; ce sont des échantillons, pas une performance matérielle revendiquée. La consommation CPU/RSS de l’hôte reste à mesurer. Le test x2APIC utilise qemu64,+x2apic; le CPU QEMU par défaut prend le fallback PIC. La suite host enregistrée précédemment passe 121 tests Rust. Les tests unitaires intégrés au kernel ne peuvent pas être compilés pour `x86_64-unknown-none` dans la toolchain disponible (crate `test` absent); le build release et le boot QEMU sont validés. Ces résultats valident cette configuration QEMU, pas une compatibilité universelle ni les performances sur matériel réel.

## Architecture et prochaines phases

FLX vise un **noyau monolithique modulaire**, avec des services isolés en espace utilisateur lorsque l’IPC, les capacités et l’isolation matérielle seront prêts. Les détails et les limites actuelles sont dans [l’architecture](docs/design/hybrid-kernel-architecture.md) et [l’état multi-architecture](docs/architecture/multiarch-implementation-status.md).

Les profils visés (PC de bureau, serveurs, mobiles/embarqué, automobile et RISC-V), leur état de validation et l’ordre des pilotes sont détaillés dans la [matrice des plateformes et périphériques](docs/architecture/device-support-matrix.md). Aujourd’hui, seul le noyau x86_64 en QEMU est validé; AArch64 et RISC-V restent des pistes distinctes, et le téléphone et l’automobile sont des objectifs de portage.

Les principes produit, critères de frugalité et gates de portabilité sont dans [Vision produit](docs/vision.md).

1. **Stabiliser les fondations (en cours)** — compléter les cycles de vie mémoire et des tâches, durcir les chemins d’erreur et figer des contrats testables pour les syscalls et l’espace utilisateur.
2. **Mesurer avant d’optimiser (à faire)** — établir des baselines reproductibles de latence, débit, mémoire et charge; séparer mesures host et QEMU et publier les configurations.
3. **Porter proprement (à faire)** — définir un handoff de démarrage neutre et intégrer le noyau complet sur AArch64; conserver RISC-V au statut expérimental tant qu’un vrai boot n’est pas validé.
4. **Étendre les pilotes (phase actuelle)** — les pilotes VirtIO RNG, block et net gèrent jusqu’à quatre instances DMA indépendantes; deux sous-réseaux IPv4/UDP distincts sont testés sous QEMU. Le routage PIT/clavier/souris par IO-APIC passe le boot et les événements injectés sous QEMU; prochaine tranche : tester les routes sur matériel PC puis ajouter les pilotes adaptés aux périphériques PC et aux cartes AArch64 choisies. MSI/MSI-X et IOMMU restent des prérequis pour une architecture générale de pilotes.
5. **Construire FLX OS (à faire)** — processus isolés, ABI stable, VFS, stockage inscriptible, réseau général, outils et environnement utilisateur.

L’objectif « s’adapter partout » signifie des contrats d’architecture explicites et des backends réellement validés, pas annoncer le support d’un processeur parce qu’il compile. L’objectif « ne rien consommer » devient une ingénierie de budgets : mémoire de base, mémoire par processus, temps CPU au repos et charge, puis consommation énergétique mesurée sur du matériel. Aucun logiciel ne consomme littéralement zéro ressource.

## Construire et lancer

### Prérequis

- Rust stable et la cible `x86_64-unknown-none`;
- QEMU `qemu-system-x86_64` et firmware OVMF (téléchargé par le runner);
- `RUSTC_BOOTSTRAP=1` pour le build `bootloader` de ce dépôt.

```bash
rustup target add x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo build --package flx-kernel --target x86_64-unknown-none
RUSTC_BOOTSTRAP=1 cargo run --package flx-runner -- --release
```

`cargo run --package flx-runner -- --release --no-run` construit l’image UEFI sans ouvrir QEMU. Les options `--userspace-smoke` et `--scheduler-linear` activent respectivement le smoke Ring 3 et le scheduler linéaire de référence.

### Tests

```bash
cargo test --package flx-mm-tests
cargo test --package flx-mm-tests --features scheduler-linear
python3 -m unittest discover -s tools/tests -v
```

Les tests Rust exercent les algorithmes mémoire et le modèle scheduler côté host; ils ne mesurent pas le matériel. Les tests Python protègent les contrats source et les attentes CI. Pour la procédure et les limites des benchmarks, voir [le protocole de performance](docs/performance/benchmark-protocol.md).

### Vérifications CI

```bash
RUSTC_BOOTSTRAP=1 tools/ci/check_boot.sh 150
RUSTC_BOOTSTRAP=1 bash tools/ci/check_userspace_smoke.sh 150
```

Sous Windows, utiliser le runner Cargo pour ouvrir QEMU. Les scripts shell CI sont conçus pour l’environnement Linux de GitHub Actions.

## Dépôts et documentation

- [`kernel/`](kernel/src) — noyau Rust `no_std`, boot UEFI x86_64;
- [`tools/runner/`](tools/runner) — construction d’image et lancement QEMU;
- [`tools/mm-tests/`](tools/mm-tests) et [`tools/tests/`](tools/tests) — validations host;
- [`docs/architecture.md`](docs/architecture.md) — état des sous-systèmes;
- [`docs/design/hybrid-kernel-architecture.md`](docs/design/hybrid-kernel-architecture.md) — décisions et jalons d’architecture;
- [`benchmarks/results/`](benchmarks/results) — échantillons de performance disponibles.

## Licence et usage commercial

Les nouvelles distributions portant cette licence sont disponibles sous la [licence personnalisée Florynx](LICENSE). Les usages personnels, éducatifs et de recherche non commerciaux sont autorisés selon ses conditions. **Tout usage commercial de ces nouvelles distributions requiert un accord écrit signé avec Florynx Labs**, avec l’une des options annuelles : **450 000 USD par an** ou **4,5 % du bénéfice net attribuable à l’usage commercial de FLX Kernel**. La licence détaille la base de calcul et les conditions de l’accord. Les versions et copies publiées auparavant sous MIT restent soumises aux droits accordés par leur licence d’origine; ce changement ne les révoque pas.

Cette licence restreint l’usage commercial sans accord payé : le projet est source-available, mais n’est pas distribué sous une licence open source approuvée OSI. Les bibliothèques et autres éléments tiers restent soumis à leurs licences respectives.

Copyright © 2026 Florynx Labs.
