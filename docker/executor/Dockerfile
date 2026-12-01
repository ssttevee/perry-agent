# syntax=docker/dockerfile:1.7
# Perry Linux executor image (design-v6 sections 4 and 8).
# Build from the repository root:
#   docker build -f docker/executor/Dockerfile -t perry-executor:dev .
#
# The image runs `perry-executor`. It needs git and a build toolchain for the commands of agents.
# It needs no Node, no pi and no model key.

ARG RUST_VERSION=1.100.0
# The suffix of the BuildKit cache id of the target directory. Use one value for each branch,
# so that two branches do not share a stale target cache.
ARG CACHE_SUFFIX=main

# ---- Build stage: build the perry-executor binary ----
FROM rust:${RUST_VERSION}-bookworm AS build
ARG RUST_VERSION
ARG CACHE_SUFFIX
ARG TARGETARCH
# Use the toolchain of the base image. This stops rustup from reading rust-toolchain.toml.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=perry-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=perry-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=perry-executor-target-${CACHE_SUFFIX}-${TARGETARCH},target=/src/target \
    cargo build --locked --release -p perry-executor \
    && install -D target/release/perry-executor /out/perry-executor

# ---- Runtime stage ----
FROM debian:bookworm-slim AS runtime
ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8

RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git procps tini \
    && rm -rf /var/lib/apt/lists/*

# A user without root rights. The key and the checkouts live in the volume /data.
RUN useradd --create-home --uid 1000 --shell /bin/bash perry \
    && mkdir -p /data && chown perry:perry /data

COPY --from=build /out/perry-executor /usr/local/bin/perry-executor
COPY docker/executor/entrypoint.sh /usr/local/bin/perry-executor-entrypoint
RUN chmod 0755 /usr/local/bin/perry-executor-entrypoint

# PERRY_EXECUTOR_TOKEN, PERRY_EXECUTOR_URL and PERRY_EXECUTOR_NAME enroll the executor on the
# first start. PERRY_EXECUTOR_CA_CERT is a PEM file with an extra CA to trust.
ENV PERRY_EXECUTOR_HOME=/data
# OCI labels. These build arguments change on each build, so keep them at the end of the
# runtime stage. A change then does not invalidate the layers above.
ARG VERSION=dev
ARG REVISION=unknown
ARG CREATED=unknown
LABEL org.opencontainers.image.title="perry-executor" \
      org.opencontainers.image.description="The Perry executor: it runs commands and terminals for agents on a Linux host." \
      org.opencontainers.image.source="https://github.com/ssttevee/perry-agent" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}"

USER perry
VOLUME ["/data"]
WORKDIR /data
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/perry-executor-entrypoint"]
CMD ["run"]
