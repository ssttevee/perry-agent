# syntax=docker/dockerfile:1.7
# Perry workspace image (design section 8).
# Build from the repository root:
#   docker build -f docker/runner/Dockerfile -t perry-workspace:dev .

ARG RUST_VERSION=1.100.0
ARG NODE_VERSION=22.23.5
# The suffix of the BuildKit cache ids of the target directory. Use one value for each branch,
# so that two branches do not share a stale target cache. See docker/runner/README.md.
ARG CACHE_SUFFIX=main

# ---- Build stage: build the perry-runner binary ----
FROM rust:${RUST_VERSION}-bookworm AS build
ARG RUST_VERSION
ARG CACHE_SUFFIX
ARG TARGETARCH
# The build id. `.git` is not in the build context, so the caller gives it. Without it,
# the binary reports `<version>+unknown`. See build/build_id.rs.
ARG PERRY_BUILD_ID=
ENV PERRY_BUILD_ID=${PERRY_BUILD_ID}
# Use the toolchain of the base image. This stops rustup from reading
# rust-toolchain.toml and from downloading the wasm32 target.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION}
WORKDIR /src
COPY . .
RUN --mount=type=cache,id=perry-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=perry-cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=perry-runner-target-${CACHE_SUFFIX}-${TARGETARCH},target=/src/target \
    cargo build --locked --release -p perry-runner --features client \
    && install -D target/release/perry-runner /out/perry-runner

# ---- Runtime stage ----
FROM node:${NODE_VERSION}-bookworm AS runtime
ARG PI_VERSION=1.7.0
# The GitHub CLI, from the official apt repository. The version is pinned. The SHA-256 is the
# checksum of the signing key (githubcli-archive-keyring.gpg). Update it when GitHub rotates the key.
ARG GH_VERSION=2.106.0
ARG GH_KEYRING_SHA256=6084d5d7bd8e288441e0e94fc6275570895da18e6751f70f057485dc2d1a811b
ENV DEBIAN_FRONTEND=noninteractive \
    LANG=C.UTF-8

# Tools for agents, plus tini as the init process.
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git iptables jq openssh-client \
        pigz procps python3 ripgrep tini xz-utils \
    && rm -rf /var/lib/apt/lists/*

# Docker Engine, CLI, buildx and compose plugin from the signed Docker apt repo.
RUN install -m 0755 -d /etc/apt/keyrings \
    && curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian bookworm stable" \
        > /etc/apt/sources.list.d/docker.list \
    && apt-get update && apt-get install -y --no-install-recommends \
        containerd.io docker-buildx-plugin docker-ce docker-ce-cli docker-compose-plugin \
    && rm -rf /var/lib/apt/lists/*

# The GitHub CLI (gh), from the signed GitHub apt repository, with a pinned version.
# The system git config makes git use `gh` for https://github.com. The `gh` helper stays silent
# when the user is not signed in, so the `git.github.com` secret of Perry (a `credential.helper`
# of the command scope, set through GIT_CONFIG_* variables) still works. Do not add an empty
# `helper =` line: it would remove the Perry helper.
RUN install -m 0755 -d /etc/apt/keyrings \
    && curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg -o /etc/apt/keyrings/githubcli.gpg \
    && echo "${GH_KEYRING_SHA256}  /etc/apt/keyrings/githubcli.gpg" | sha256sum -c - \
    && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli.gpg] https://cli.github.com/packages stable main" \
        > /etc/apt/sources.list.d/github-cli.list \
    && apt-get update && apt-get install -y --no-install-recommends "gh=${GH_VERSION}" \
    && rm -rf /var/lib/apt/lists/* \
    && git config --system credential.https://github.com.helper '!/usr/bin/gh auth git-credential' \
    && git config --system credential.https://gist.github.com.helper '!/usr/bin/gh auth git-credential' \
    && gh --version

# Pi coding agent. The version is a build arg.
RUN npm install -g --ignore-scripts "@earendil-works/pi-coding-agent@${PI_VERSION}" \
    && npm cache clean --force \
    && pi --version

COPY --from=build /out/perry-runner /usr/local/bin/perry-runner
# The Perry pi extension (the `delegate` tool and the side chat parts). The runner adds
# `--extension` for it.
COPY docker/runner/pi/perry/*.ts docker/runner/pi/perry/package.json /opt/perry/pi/perry/
# The extension introspection script (WI-059). The runner runs it with Node. The test file stays out.
COPY docker/runner/pi/introspect/introspect.mjs /opt/perry/pi/introspect/introspect.mjs
COPY docker/runner/entrypoint.sh /usr/local/bin/perry-entrypoint
RUN chmod 0755 /usr/local/bin/perry-entrypoint

# The runner daemon needs PERRY_RUNNER_TOKEN at run time. The server sets it
# when it creates the container (WI-013). PERRY_RUNNER_STUB=1 runs
# `sleep infinity` in place of the daemon. Use it only to debug the image.
# GH_CONFIG_DIR keeps the `gh auth login` sign-in on the volume, so that a recreate keeps it.
ENV PI_CODING_AGENT_DIR=/ws/.agent \
    GH_CONFIG_DIR=/ws/.config/gh \
    PERRY_WS_ROOT=/ws \
    PERRY_RUNNER_LISTEN=0.0.0.0:7070

# OCI labels. These build arguments change on each build, so keep them at the end of the
# runtime stage. A change then does not invalidate the layers above.
ARG VERSION=dev
ARG REVISION=unknown
ARG CREATED=unknown
LABEL org.opencontainers.image.title="perry-workspace" \
      org.opencontainers.image.description="The Perry workspace container: pi, git worktrees, terminals and Docker for one workspace." \
      org.opencontainers.image.source="https://github.com/ssttevee/perry-agent" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}"

VOLUME ["/ws", "/var/lib/docker"]
WORKDIR /ws
EXPOSE 7070
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/perry-entrypoint"]
