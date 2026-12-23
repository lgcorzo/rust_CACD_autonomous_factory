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

# Stage 1b: Build deepwiki-rs (headless AST index & context slicer)
FROM rust:1.94-slim-bookworm AS deepwiki-builder
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    build-essential \
    cmake \
    git \
    && rm -rf /var/lib/apt/lists/*
RUN git clone --depth 1 https://github.com/lgcorzo/deepwiki-rs.git /usr/src/deepwiki-rs \
    && cd /usr/src/deepwiki-rs \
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
    && pip install --break-system-packages specify-cli \
    && rm -rf /var/lib/apt/lists/*

# Copy the binaries from the builder
COPY --from=builder /usr/src/app/target/release/factory-cli .
COPY --from=builder /usr/src/app/target/release/factory-mcp-server .
COPY --from=builder /usr/src/app/target/release/trigger_mission .
COPY --from=builder /usr/src/app/target/release/trigger_deep_search .
COPY --from=deepwiki-builder /usr/src/deepwiki-rs/target/release/deepwiki-rs .

# Default command
CMD ["./factory-cli"]
