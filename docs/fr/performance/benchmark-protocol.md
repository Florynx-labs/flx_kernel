# Protocole de benchmark FLX Kernel

Ce document définit la collecte de référence pour l’issue #31. Il n’invente aucun chiffre de performance. Une mesure valide provient d’un harnais versionné exécuté sur la révision du noyau mesurée.

## Environnement à consigner

Chaque campagne doit inclure :
- SHA Git et état propre ou modifié du worktree;
- version Rust, triple cible et profil release;
- version QEMU, machine/CPU, accélérateur (TCG/KVM), mémoire et firmware;
- OS hôte et CPU pour les mesures côté hôte;
- nombre d’itérations d’échauffement et mesurées;
- échantillons bruts, médiane, p95, p99, minimum et maximum;
- nature de la mesure : microbenchmark hôte ou mesure invité/noyau.

Ne jamais comparer des durées hôte et noyau comme si elles mesuraient le même chemin.

## Mesures noyau requises

| Domaine | Opération | Vérification de correction requise |
|---|---|---|
| Mémoire physique | Débit/latence alloc/free de frames | Frames uniques, alignées et rendues une seule fois |
| Heap | Classes de taille alloc/free et croissance | Auto-tests allocateur, gardes et canaries |
| Espaces d’adresses | Activation d’espace | Relecture racine active et isolation des mappings |
| TLB | Invalidation page seule et complète | Aucune traduction périmée après mutation |
| Synchronisation | Acquisition de lock sans/avec contention | Exclusion mutuelle et contrat en contexte IRQ |
| Interruptions | Latence interruption→handler | Nombre attendu et aucun vecteur inattendu |

## Règles de mesure

1. Construire le même artefact release pour baseline et candidat.
2. Exécuter au moins 30 lots mesurés après échauffement et conserver chaque échantillon.
3. Rapporter les distributions, pas seulement une moyenne.
4. Répéter chaque configuration QEMU au moins trois fois.
5. Ne pas désactiver sécurité mémoire, validation ou synchronisation pour améliorer un score.
6. Toute optimisation inclut données avant/après et test de correction du chemin concerné.
7. Si l’opération n’existe pas (par exemple changement de contexte production), noter **non mesurable** au lieu de substituer un benchmark hôte sans rapport.

## Format des résultats

Stocker les CSV sous `benchmarks/results/<cible>/<commit>.csv` et un résumé Markdown voisin. Colonnes :

`benchmark,target,commit,environment,iteration,elapsed_ns,unit,notes`

Le résumé décrit environnement, commande, lien vers données brutes, médiane/p95/p99 et écarts au protocole.

## Premier harnais hôte

Lancer `bash tools/benchmarks/run-host-memory.sh` pour mesurer les lots alloc/free de frames, un pool fragmenté avec frames libres alternées et des allocations heap de 32, 128 et 512 octets.

Le runner note commit, compilateur Rust, OS/architecture hôte, échauffement, échantillons bruts et médiane/p95/p99. Il écrit CSV et résumé sous `benchmarks/results/host/`.

**Attention :** `flx-mm-tests` utilise `std::Mutex`. Le harnais mesure les algorithmes d’allocation plus la synchronisation hôte, pas le spinlock noyau, la latence IRQ, le TLB ni QEMU. Ne pas comparer directement ces mesures aux valeurs noyau et ne pas les utiliser pour clore l’issue #31.

## État des baselines

**Baseline noyau : pas encore mesurée.** Le harnais hôte est un premier point reproductible, pas un remplacement des benchmarks noyau. Activation d’espace d’adresses, invalidation TLB, contention spinlock et latence IRQ restent à mesurer avec des harnais matériels. Ne pas déclarer l’issue #31 terminée sans mesures requises et vérifications de correction avant/après.
