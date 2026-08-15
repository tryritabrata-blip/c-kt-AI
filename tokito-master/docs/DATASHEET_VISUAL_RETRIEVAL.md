# Datasheet Visual Retrieval (DS-ViRe)

Public project: https://github.com/TokitoAI/tokito-dsvire

- Canonical architecture: [TECHNICAL_BIBLE.md](https://github.com/TokitoAI/tokito-dsvire/blob/main/docs/TECHNICAL_BIBLE.md)
- Internal publication + Tokito wiring plans: [DSVIRE_INTERNAL.md](DSVIRE_INTERNAL.md)

Do not re-implement ColPali-on-PDF inside `tokito-native`. See [memory/datasheet-visual-retrieval.md](../memory/datasheet-visual-retrieval.md).

## Desktop workflow

1. Sign in under **Settings > Account** and open the target design.
2. In **Place > Add part by MPN**, enter the exact manufacturer, MPN, and
   package identity.
3. Choose **Index datasheet PDF** and select a PDF no larger than 25 MiB.
4. Tokito hashes and uploads the file asynchronously with a stable
   idempotency key. The job is permanently scoped to the active project and
   design.
5. Queued, running, retry, abstained, failed, cancelled, and succeeded state
   arrives through the resumable Companion SSE journal. Tokito reconciles the
   authoritative job list after reconnect and supports cooperative cancel.

The desktop never calls the private DS-ViRe service directly. Tokito Cloud
owns admission, storage, leased execution, evidence persistence, extraction,
and publication. A successful job publishes a catalog revision; use **Resolve
& place** afterward to retrieve that revision through the normal catalog path.
