# Essayer FLX Kernel sur un PC x86_64

Cette procédure démarre le prototype depuis une clé USB amovible. Elle n’installe pas FLX sur le disque interne. La cible de cet essai est un PC x86_64 avec un firmware UEFI 64 bits. Secure Boot n’est pas pris en charge, car l’image n’est pas signée.

## Construire l’image

Depuis la racine du dépôt, avec Rust et la cible `x86_64-unknown-none` installés :

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner --release -- --no-run
```

Le résultat `target/flx-kernel-uefi-release.img` est une image UEFI brute. Le runner ne modifie aucun disque physique. Vérifie que l’image vient de ton build local avant de l’écrire sur un support amovible.

## Préparer une clé USB de test

Utilise une clé de test dont le contenu peut être effacé. Écris le fichier `.img` en mode image brute avec un outil de flash disque. Confirme que la destination choisie est la clé USB et non un disque interne. Éteins le PC, branche la clé et choisis son entrée UEFI dans le menu de démarrage ponctuel. Ne change pas l’ordre de démarrage permanent.

Désactive Secure Boot pour cette session si le firmware bloque l’image, puis réactive-le après l’essai. FLX est expérimental : ne le lance pas sur une machine qui héberge une charge de travail critique.

## Résultat attendu et limites

L’affichage utilise le framebuffer fourni par UEFI/GOP et une console logicielle. Aucun rendu 3D ni pilote direct Intel, AMD ou NVIDIA n’est inclus. Les périphériques VirtIO de QEMU ne sont pas présents sur un PC physique. Il faut un écran compatible GOP pour voir la console. Une sortie série COM1 à 115200 8N1 peut fournir un journal si la machine expose un port série accessible.

Les firmwares et matériels x86 diffèrent. Pour un premier essai, note le modèle de CPU, la version du firmware, la carte graphique, le mode UEFI et les dernières lignes affichées ou le journal série. Un blocage, un écran noir ou un redémarrage signifie que cette configuration n’est pas validée; cela ne prouve pas un support général des PC.

## Périmètre matériel actuel

- Le boot UEFI x86_64, l’allocation de frames, les interruptions et les pilotes VirtIO sont validés sous QEMU/OVMF; aucun matériel physique n’est certifié.
- Le framebuffer UEFI est une interface générique fournie par le firmware. FLX dessine le texte en logiciel et ne reprogramme pas les modes vidéo.
- Le support graphique direct commence par VirtIO-GPU 2D sous QEMU. Les pilotes Intel, AMD et NVIDIA exigent des générations précises, la gestion des modes d’affichage, du DMA et des interruptions; ils ne sont pas disponibles.
- NVMe/AHCI, contrôleurs USB hôte, Wi-Fi, audio, MSI/MSI-X, IOMMU et SMP ne sont pas encore des pilotes PC utilisables.

## Travaux parallèles sur les architectures

- **AArch64 :** l’image UEFI distincte teste EL1, GICv3, Generic Timer et l’allocation/libération d’ASID matériel, mais ne démarre pas le noyau complet. Le backend AArch64 de tables de pages n’est pas encore relié au point d’entrée complet ni au handoff mémoire du firmware.
- **RISC-V 64 :** des primitives S-mode/SBI et un smoke OpenSBI séparé existent. Un boot de production demande un handoff neutre, Sv39, la distribution des traps et le PLIC.

Ces cibles restent expérimentales. Ne les essaie pas sur du matériel physique avant qu’un boot du noyau complet et une matrice propre à la carte soient disponibles.
