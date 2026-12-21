# syntax=docker/dockerfile:1.7

FROM rust:1.99-slim-bookworm AS builder

WORKDIR /src

RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential \
    && rm -rf /var/lib/apt/lists/*

# Copy workspace manifests and source trees for locked release build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY crates ./crates

RUN cargo build --release --locked -p obsidian-hub \
    && (command -v strip >/dev/null 2>&1 && strip --strip-all /src/target/release/obsidian-mcp-hub || true) \
    && test -x /src/target/release/obsidian-mcp-hub \
    && mkdir -p /vault /cache

FROM gcr.io/distroless/cc-debian12:nonroot

LABEL org.opencontainers.image.title="obsidian-mcp-hub" \
      org.opencontainers.image.description="Hardened Streamable HTTP (2025-11-25) MCP hub for Obsidian vaults" \
      org.opencontainers.image.source="https://github.com/pranayyelugam/obsidian-mcp" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0"

USER 65532:65532
WORKDIR /vault

COPY --from=builder --chown=65532:65532 /vault /vault
COPY --from=builder --chown=65532:65532 /cache /cache
COPY --from=builder --chown=65532:65532 /src/target/release/obsidian-mcp-hub /usr/local/bin/obsidian-mcp-hub

ENV XDG_CACHE_HOME=/cache

EXPOSE 8787

ENTRYPOINT ["/usr/local/bin/obsidian-mcp-hub"]
CMD ["serve", "--vault", "/vault", "--http", "127.0.0.1:8787", "--auth-token-file", "/run/secrets/http_token"]
