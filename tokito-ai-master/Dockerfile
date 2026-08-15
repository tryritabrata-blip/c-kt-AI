# tokito-ai-api — production image.
#
# Build:
#   docker build -t tokito-ai .
#
# Run:
#   docker run -p 8080:8080 \
#     -e TOKITO_AI_UPSTREAM_API_KEY=<xai-key> \
#     tokito-ai

FROM rust:1.88-slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /work
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY migrations ./migrations

RUN cargo build --release -p tokito-ai-api -p tokito-ai-symbol-extractor -p tokito-ai-backup

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
        ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 tokito

COPY --from=builder /work/target/release/tokito-ai-api /usr/local/bin/tokito-ai-api
COPY --from=builder /work/target/release/tokito-symbol-extractor /usr/local/bin/tokito-symbol-extractor
COPY --from=builder /work/target/release/tokito-ai-backup /usr/local/bin/tokito-ai-backup

USER tokito

ENV TOKITO_AI_ADDR=0.0.0.0:8080 \
    TOKITO_AI_UPSTREAM_BASE_URL=https://api.x.ai/v1 \
    RUST_LOG=tokito_ai_api=info,tokito_ai_llm_gateway=info,tower_http=info

EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=3s --retries=3 \
    CMD curl --fail --silent --show-error --max-time 2 http://localhost:8080/v1/health || exit 1

ENTRYPOINT ["/usr/local/bin/tokito-ai-api"]
