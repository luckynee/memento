# Deployment

If an older deployment still uses Qdrant, follow the [migration guide](../docs/GUIDE.md#moving-legacy-qdrant-data-to-sqlite) before replacing its Compose file. A new SQLite volume does not contain the old Qdrant memories.

For a fresh deployment, from the repository root:

```sh
docker compose -f deploy/compose.yaml up -d --build
docker compose -f deploy/compose.yaml logs -f
docker compose -f deploy/compose.yaml down
```

SQLite data persists in the `sqlite_storage` volume. The daemon is exposed on
`127.0.0.1:7377`. The image build downloads
the embedding model, so containers start offline. Set `MEMENTO_TOKEN` in the
environment to require `Authorization: Bearer <token>` on every route except
`/health`. The service uses `restart: unless-stopped`, so it comes back after
a reboot until you run `down`.

The image embeds with the Candle CPU backend and has no AVX2 requirement. The
image provides its own glibc runtime.

Native mode is the default for new setups. For Docker-free operation, install the release binaries and run
`memento setup --daemon native`. Native mode uses SQLite and the Candle
embedder, downloads the model during setup, and starts on demand for CLI, MCP,
and OpenCode plugin requests. It exits after 30 minutes without requests by
default. Its database is separate from the Docker SQLite volume.

When launching `mementod` directly rather than through native setup, set
`MEMENTO_SQLITE_PATH` to select a database. The default is
`${XDG_DATA_HOME:-~/.local/share}/memento/memento.db`.
