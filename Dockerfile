# Stage 1: Build the Rust workspace
FROM rust:1.94-slim-bookworm AS builder

WORKDIR /usr/src/app
COPY . .

ARG SENTRY_RELEASE
ENV SENTRY_RELEASE=${SENTRY_RELEASE}

# Install build dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    protobuf-compiler \
    build-essential \
    cmake \
    perl-modules \
    libcurl4-openssl-dev \
    && rm -rf /var/lib/apt/lists/*


# Build all workspace members with the real Kafka implementation enabled for
# factory-cli. Without this feature, the poller silently uses mock Kafka.
RUN cargo build --release --workspace --features factory-cli/production,factory-mcp-server/production

# Bundle rustfmt and its rustup shared library dependencies for offline formatting
RUN rustup component add rustfmt \
    && mkdir -p /opt/rustfmt/bin /opt/rustfmt/lib \
    && RUSTFMT_BIN="$(rustup which rustfmt)" \
    && cp -L "$RUSTFMT_BIN" /opt/rustfmt/bin/rustfmt \
    && ldd "$RUSTFMT_BIN" | awk '/rustup/ {print $3}' | xargs -r -I{} cp -L {} /opt/rustfmt/lib/

# Stage 1b: Build deepwiki-rs (headless AST index & context slicer)
FROM rust:1.94-slim-bookworm AS deepwiki-builder
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    build-essential \
    cmake \
    git \
    && rm -rf /var/lib/apt/lists/*
ARG DEEPWIKI_RS_REV=50fd66be7f4916ad972cd4cda87594c1afe89154
RUN git clone https://github.com/lgcorzo/deepwiki-rs.git /usr/src/deepwiki-rs \
    && cd /usr/src/deepwiki-rs \
    && git fetch origin "${DEEPWIKI_RS_REV}" \
    && git checkout "${DEEPWIKI_RS_REV}" \
    && cargo build --release

# Stage 2: Final runtime image
FROM debian:bookworm-slim

WORKDIR /usr/local/bin

# Install runtime dependencies and real specify-cli
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl-dev \
    python3 \
    python3-pip \
    git \
    curl \
    zstd \
    && pip install --no-cache-dir --break-system-packages specify-cli==1.5.1 \
    && rm -rf /var/lib/apt/lists/*

# Copy the binaries from the builder
COPY --from=builder /usr/src/app/target/release/factory-cli .
COPY --from=builder /usr/src/app/target/release/factory-mcp-server .
COPY --from=builder /usr/src/app/target/release/trigger_mission .
COPY --from=builder /usr/src/app/target/release/trigger_deep_search .
COPY --from=deepwiki-builder /usr/src/deepwiki-rs/target/release/deepwiki-rs .
COPY --from=builder /opt/rustfmt/bin/rustfmt /usr/local/libexec/rustfmt
COPY --from=builder /opt/rustfmt/lib/ /usr/local/lib/rustfmt/
RUN printf '#!/bin/sh\nexport LD_LIBRARY_PATH="/usr/local/lib/rustfmt:${LD_LIBRARY_PATH:-}"\nexec /usr/local/libexec/rustfmt "$@"\n' > /usr/local/bin/rustfmt \
    && chmod +x /usr/local/bin/rustfmt \
    && /usr/local/bin/rustfmt --version

# Run as non-root user matching Kubernetes securityContext (10001:10001)
RUN groupadd --gid 10001 darkgravity \
    && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin darkgravity
USER 10001:10001

# Default command
CMD ["./factory-cli"]
