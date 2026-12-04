<p align="center">
  <img src="https://raw.githubusercontent.com/Florynx-labs/flx_kernel/main/asset/flx-cover.png" alt="FLX Kernel — Florynx Labs" width="100%"/>
</p>

<p align="center">
  <strong>FLX Kernel</strong> — le noyau Rust de Florynx Labs pour bâtir FLX OS<br/>
  Un projet malien, conçu pour devenir portable, frugal et généraliste
</p>

<p align="center">
  <a href="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml"><img src="https://github.com/Florynx-labs/flx_kernel/actions/workflows/ci.yml/badge.svg" alt="CI"/></a>
  <img src="https://img.shields.io/badge/version-v0.2.0-blue?style=flat-square" alt="v0.2.0"/>
  <img src="https://img.shields.io/badge/validated-x86__64%20%2B%20QEMU-lightgrey?style=flat-square" alt="x86_64 validated in QEMU"/>
  <img src="https://img.shields.io/badge/runtime-Rust_no__std-red?style=flat-square" alt="Rust no_std"/>
  <img src="https://img.shields.io/badge/license-Florynx%20custom-orange?style=flat-square" alt="Florynx custom license"/>
</p>

**L’ambition de Florynx Labs est de construire le « Linux malien » : un système d’exploitation généraliste conçu au Mali, écrit en Rust et adapté aux besoins du pays comme aux usages internationaux.** FLX Kernel est un nouveau noyau; il n’est ni un dérivé du noyau Linux ni une promesse de compatibilité avec Linux.

Nous voulons qu’il puisse évoluer des ordinateurs modestes et systèmes embarqués vers les postes de travail et serveurs, puis vers plusieurs architectures. La portabilité, la consommation mémoire et les performances sont des objectifs à mesurer. Le prototype actuel ne les a pas encore démontrés sur une large gamme de matériel.

## État du projet

**Version : 0.2.0 — prototype x86_64 en développement actif.** Le noyau démarre avec UEFI sous QEMU/OVMF. Le chemin validé comprend les interruptions, un allocateur de frames, un heap à croissance bornée, des tables de pages x86_64, le préemptage de tâches kernel, la sauvegarde FPU de base et un smoke test ELF Ring 3.

Le dépôt ne contient pas encore un système d’exploitation complet prêt pour des utilisateurs ou une production. En particulier :

- **x86_64** est le seul démarrage complet du noyau validé. Le chemin matériel actuel utilise PIC/PIT, UART 16550 et clavier PS/2.
- **Ring 3** est une démonstration à tâche unique. Le syscall `write` est validé; l’ABI syscall, la sortie de processus, le chargement multi-processus et le reaper ne sont pas prêts pour la production.
- **AArch64** dispose d’une image UEFI de smoke test indépendante. Le noyau FLX complet ne démarre pas encore sur cette architecture.
- **RISC-V** est au stade de vérifications isolées de primitives; aucun démarrage du noyau complet n’est validé.
- **Stockage, systèmes de fichiers, réseau, APIC, SMP et modèle général de pilotes** restent à construire.
- **La frugalité n’est pas encore chiffrée** : il manque des budgets mémoire/CPU reproductibles et des mesures sur du matériel modeste.

Le smoke test release de référence :

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner -- --release --userspace-smoke
```

Il démarre QEMU avec la fenêtre visible. Le test CI headless vérifie les marqueurs UEFI, paging, heap et Ring 3.

## Architecture et prochaines phases

FLX vise un **noyau monolithique modulaire**, avec des services isolés en espace utilisateur lorsque l’IPC, les capacités et l’isolation matérielle seront prêts. Les détails et les limites actuelles sont dans [l’architecture](docs/design/hybrid-kernel-architecture.md) et [l’état multi-architecture](docs/architecture/multiarch-implementation-status.md).

Les principes produit, critères de frugalité et gates de portabilité sont dans [Vision produit](docs/vision.md).

1. **Stabiliser les fondations** — cycles de vie mémoire, espace utilisateur, syscall, préemption et reaping; tests de panne et invariants.
2. **Mesurer avant d’optimiser** — latence et débit du kernel, p95/p99, coût mémoire et comportement sous charge; séparer mesures host et QEMU.
3. **Porter proprement** — handoff de démarrage neutre, puis démarrage réel du noyau complet sur AArch64; concevoir les autres backends à partir de matériel et tests réels.
4. **Ajouter les pilotes** — interfaces de périphériques, gestion des interruptions et mémoire DMA, avec des tests QEMU ou matériels pour chaque pilote.
5. **Construire FLX OS** — processus, ABI stable, VFS, stockage, réseau, outils et environnement utilisateur.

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
