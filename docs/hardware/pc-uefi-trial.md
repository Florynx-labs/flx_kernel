# Essayer FLX Kernel sur un PC x86_64

Cette procédure lance le prototype depuis une clé USB amovible. Elle ne l’installe pas sur le
disque interne. Le chemin supporté pour cet essai est un PC x86_64 avec firmware UEFI 64 bits.
Le démarrage Secure Boot n’est pas pris en charge, car l’image n’est pas signée.

## Construire l’image

Depuis la racine du dépôt, avec Rust et la cible `x86_64-unknown-none` installés :

```powershell
$env:RUSTC_BOOTSTRAP = '1'
cargo run --package flx-runner --release -- --no-run
```

L’image brute UEFI produite est `target/flx-kernel-uefi-release.img`. Le runner ne modifie aucun
disque physique. Vérifier que cette image vient du build local avant de la copier sur un support.

## Préparer une clé de test

Utiliser une clé USB de test dont le contenu peut être effacé. Écrire le fichier `.img` en mode
image brute avec un outil de flash de disque, en vérifiant soigneusement que la destination est la
clé USB et non le disque interne. Éteindre le PC, connecter la clé, puis choisir l’entrée UEFI de
cette clé dans le menu de démarrage ponctuel. Ne pas changer l’ordre de démarrage permanent.

Désactiver Secure Boot pour cette session si le firmware le bloque, puis le réactiver après le
test. FLX est un noyau expérimental : ne pas le lancer sur une machine qui héberge une charge de
travail critique.

## Résultat attendu et limites

L’écran utilise le framebuffer fourni par UEFI/GOP et une console logicielle; aucune accélération
3D ni pilote propriétaire Intel, AMD ou NVIDIA n’est intégré. Les périphériques VirtIO présents
dans QEMU ne seront pas présents sur un PC physique. Un écran et un logo UEFI compatibles GOP
sont nécessaires pour voir la console. La sortie série COM1 à 115200 8N1 peut fournir un journal
si la machine expose un port série accessible.

Le firmware et le matériel x86 diffèrent. Pour ce premier essai, noter le modèle CPU, la version
du firmware, la carte graphique, le mode UEFI, et conserver les dernières lignes affichées ou le
journal série. Un blocage, écran noir ou reboot signifie que cette configuration n’est pas encore
validée; il ne faut pas en déduire un support PC général.

## Périmètre matériel actuel

- Le boot x86_64 UEFI, l’allocateur, les interruptions et les pilotes VirtIO sont validés sous
  QEMU/OVMF; le matériel physique n’a pas encore été certifié.
- Le framebuffer UEFI est une interface d’affichage générique transmise par le firmware. FLX
  dessine des caractères en logiciel et ne reprogramme pas les modes vidéo.
- Les pilotes directs GPU commenceront par VirtIO-GPU 2D sous QEMU. Les pilotes Intel, AMD et
  NVIDIA nécessitent des générations de cartes ciblées, des modes d’affichage et une gestion DMA/
  interruptions; ils ne sont pas annoncés comme disponibles.
- NVMe/AHCI, contrôleurs USB, Wi-Fi, audio, MSI/MSI-X, IOMMU et SMP ne sont pas des pilotes PC
  utilisables à ce stade.

## Architecture en parallèle

- AArch64 : l’image UEFI séparée teste EL1, GICv3 et Generic Timer, mais ne démarre pas le noyau
  complet. La suite est le handoff mémoire commun, les tables de pages AArch64 et l’entrée FLX.
- RISC-V 64 : les primitives S-mode/SBI sont compilées séparément; il faut ajouter une entrée
  OpenSBI, Sv39, trap dispatch et PLIC avant un boot QEMU complet.

Ces deux pistes sont expérimentales et ne doivent pas être essayées sur matériel réel avant un
boot complet de chaque architecture et une matrice de carte précise.
