# syntax=docker/dockerfile:1.7
# Coordinator (axum): Desktop-API, Admin-Panel, interne Routen.
# Build-Kontext ist das Repo-Root:
#   docker build -f docker/coordinator.Dockerfile -t gala/coordinator .

# trixie statt bookworm: die vorgebaute ONNX Runtime (ort, Feature "embed")
# braucht glibc >= 2.38 (__isoc23_strtol); bookworm hat 2.36.
FROM rust:1-trixie AS build
# rust-toolchain.toml verlangt u. a. das wasm32-Target (für die Desktop-App);
# für den Server-Build genügt der mitgelieferte stable-Toolchain.
ENV RUSTUP_TOOLCHAIN=stable
RUN apt-get update \
    && apt-get install -y --no-install-recommends libssl-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# Cargo-Features des Coordinators. "embed" aktiviert den Dokumenten-Chatbot
# (BGE-M3 über fastembed/ONNX Runtime für die Frage-Embeddings); ohne das
# Feature antwortet POST /api/v1/chat mit 501.
ARG FEATURES="embed"
# PDFium (Apache-2.0/BSD, nicht im Repo): Text aus PDF-Antworten der Lieferanten.
ARG PDFIUM_URL=https://github.com/bblanchon/pdfium-binaries/releases/latest/download/pdfium-linux-x64.tgz
COPY . .
# Cache-Mounts: Registry und Build-Verzeichnis überleben zwischen Builds.
# Das Binary wird innerhalb desselben RUN aus dem Cache-Mount herauskopiert.
# sharing=locked: die Registry wird mit dem Worker-Build geteilt (siehe dort).
RUN --mount=type=cache,id=gala-cargo-registry,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=gala-cargo-git,target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=gala-target-coordinator,target=/src/target \
    cargo build --release --locked -p coordinator --features "$FEATURES" \
    && mkdir -p /out \
    && cp target/release/coordinator /out/coordinator
RUN curl -fsSL "$PDFIUM_URL" | tar -xz -C /out lib/libpdfium.so

FROM debian:trixie-slim
# curl: Healthcheck im compose-File
RUN apt-get update \
    && apt-get install -y --no-install-recommends libssl3t64 ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    # UID/GID 10001 = Host-Nutzer "gala" (Dateien in /srv/gala/data, /var/lib/gala/state)
    && groupadd --system --gid 10001 gala \
    && useradd --system --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin gala \
    && mkdir -p /srv/gala/data /var/lib/gala/state \
    && chown gala:gala /srv/gala/data /var/lib/gala/state
COPY --from=build /out/coordinator /usr/local/bin/coordinator
COPY --from=build /out/lib/libpdfium.so /usr/local/lib/gala/libpdfium.so
USER gala:gala
WORKDIR /home
ENV GALA_BIND=0.0.0.0:8080 \
    GALA_INTERNAL_BIND=0.0.0.0:8081 \
    GALA_DATA_DIR=/srv/gala/data \
    GALA_STATE_DIR=/var/lib/gala/state \
    GALA_EMBED_CACHE_DIR=/srv/gala/data/models/fastembed \
    PDFIUM_DIR=/usr/local/lib/gala
EXPOSE 8080 8081
# Versionsnummer des Builds (setzt die CI, z. B. 0.1.12), erscheint im Admin-Panel.
ARG GALA_VERSION=""
ENV GALA_VERSION=${GALA_VERSION}
ENTRYPOINT ["coordinator"]
