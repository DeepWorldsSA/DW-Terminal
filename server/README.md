# dw-sync

Serveur de synchronisation de DW Terminal. Chiffrement de bout en bout : le serveur ne voit jamais le
mot de passe ni la clé de données. Il stocke des blobs opaques. Un seul binaire, une base SQLite (WAL).

## Build

```sh
cd server
cargo build --release      # target/release/dw-sync(.exe)
cargo test
```

## Commandes

```sh
dw-sync serve [--db path] [--listen 127.0.0.1:8787] [--trust-proxy] [--quota-mb N]
dw-sync invite <user>       # prints a single-use code, valid 7 days
dw-sync devices <user>      # lists device ids, names, created, last seen
dw-sync revoke <device_id>  # the device gets 401 on its next request
dw-sync deluser <user>      # deletes the user, devices, conversations and chunks
```

- `--db` vaut `dw-sync.db` dans le dossier courant par défaut. Toutes les commandes l'acceptent.
- `--quota-mb` vaut 2048 par défaut. Le quota couvre les chunks et le blob des onglets.
- Le serveur écoute sur `127.0.0.1` par défaut. Placer Caddy devant pour le TLS.
- `--trust-proxy` : l'IP client vient de la dernière entrée de `X-Forwarded-For`. Activer cette option
  seulement derrière un reverse proxy local.

Créer un compte : `dw-sync invite alice`, puis transmettre le code à l'utilisateur. Le client
l'utilise une seule fois. `invite` sur un compte déjà enregistré est refusé.

## Caddy

```caddyfile
sync.example.com {
    reverse_proxy 127.0.0.1:8787
}
```

Caddy obtient le certificat TLS seul. Lancer `dw-sync serve --trust-proxy` derrière lui.

## Service systemd (Linux)

```ini
# /etc/systemd/system/dw-sync.service
[Unit]
Description=DW Terminal sync server
After=network.target

[Service]
User=dwsync
WorkingDirectory=/var/lib/dw-sync
ExecStart=/usr/local/bin/dw-sync serve --db /var/lib/dw-sync/dw-sync.db --trust-proxy
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/dw-sync

[Install]
WantedBy=multi-user.target
```

```sh
sudo systemctl enable --now dw-sync
journalctl -u dw-sync -f
```

## Service Windows

Le binaire n'implémente pas l'API Service Control Manager. `sc create` seul ne suffit donc pas.
Utiliser NSSM (ou WinSW) :

```bat
nssm install dw-sync C:\dw-sync\dw-sync.exe serve --db C:\dw-sync\dw-sync.db --trust-proxy
nssm set dw-sync AppDirectory C:\dw-sync
nssm start dw-sync
```

## Sauvegarde

La base est un seul fichier SQLite en mode WAL. Deux options :

- Arrêter le service, copier `dw-sync.db` (et `dw-sync.db-wal` s'il existe), redémarrer.
- Service actif : `sqlite3 dw-sync.db ".backup backup.db"`. Ne pas copier `dw-sync.db` seul pendant
  que le serveur écrit : les dernières écritures sont dans `-wal`.

## Identité du serveur (`server_id`)

Le serveur crée un `server_id` aléatoire de 16 octets à la création de la base. Il le garde dans la
table `meta`. Ce `server_id` ne change jamais. `GET /v1/info` (sans authentification) le publie.

Chaque client utilise le `server_id` pour dériver les clés de chaque utilisateur. Conséquences :

- Une restauration doit remettre la même base. Une sauvegarde de cette section copie tout le
  fichier SQLite, donc elle garde le `server_id`.
- Une base neuve donne un nouveau `server_id`. Les comptes de l'ancienne base ne marchent plus avec elle.
- Changer le domaine ou l'IP du serveur ne pose aucun problème. Le nom d'hôte n'entre pas dans la
  dérivation des clés.

## Ce que l'administrateur voit

Visible en clair dans la base et les logs :

- noms d'utilisateur, noms des appareils, ids des appareils ;
- UUID des conversations, génération, taille en clair de chaque chunk, taille chiffrée ;
- dates de création, de dernière activité, état du lease (quel appareil tient quelle conversation) ;
- IP des clients (logs du reverse proxy ; le serveur n'en garde qu'en mémoire pour le rate limit).

Chiffré (illisible pour l'administrateur) : le contenu des conversations, le blob des onglets (titres,
chemins, cwd), la clé de données. Le serveur stocke SHA-256 de l'`auth_key`, des tokens et des codes
d'invitation. Il ne stocke jamais le mot de passe.

Chaque requête produit une ligne de log : méthode, chemin sans query, statut, durée. Jamais de token
ni de body.
