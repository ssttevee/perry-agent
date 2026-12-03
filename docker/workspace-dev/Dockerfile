# syntax=docker/dockerfile:1.7
# Perry development workspace image (design v8, section 3).
# It adds the tools that build and test Perry to the workspace image.
# Build from the repository root:
#   docker build -f docker/workspace-dev/Dockerfile -t perry-workspace-dev:dev .
# Or use scripts/dev/images.sh, which builds the base image first.

ARG BASE_IMAGE=perry-workspace:dev
FROM ${BASE_IMAGE}

# The stable toolchain is pinned, so that a build does not change when Rust releases a new
# version. The root rust-toolchain.toml says "stable". The image links this version as "stable".
ARG RUST_STABLE_VERSION=1.100.1
# The toolchain of ui/ (ui/rust-toolchain.toml).
ARG RUST_UI_VERSION=1.100.0
ARG ZIG_VERSION=0.17.0
# SHA-256 of the Zig archives, from https://ziglang.org/download/index.json.
ARG ZIG_SHA256_AARCH64=9e8d11661d4ae3bd57702a3832781e23ad151dde5798e16a5ccd503f65234ff8
ARG ZIG_SHA256_X86_64=1cbe9df9f27e6b78d14ccbca43b6703a404ef79ef1c463de901d7f088d4e2026
ARG ACTIONLINT_VERSION=1.7.12
# SHA-256 of the actionlint archives, from the checksums file of the release.
ARG ACTIONLINT_SHA256_ARM64=325e971b6ba9bfa504672e29be93c24981eeb1c07576d730e9f7c8805afff0c6
ARG ACTIONLINT_SHA256_AMD64=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
ARG SHELLCHECK_VERSION=0.11.0
# SHA-256 of the shellcheck archives (the release has no checksums file).
ARG SHELLCHECK_SHA256_AARCH64=12b331c1d2db6b9eb13cfca64306b1b157a86eb69db83023e261eaa7e7c14588
ARG SHELLCHECK_SHA256_X86_64=8c3be12b05d5c177a04c29e3c78ce89ac86f1595681cab149b65b97c4e227198
ARG CARGO_ZIGBUILD_VERSION=0.24.1
ARG SCCACHE_VERSION=0.20.1
ARG TARGETARCH

ENV DEBIAN_FRONTEND=noninteractive

# The packages of the UI build and tests. scripts/dev/linux-deps.sh holds the list. CI uses it too.
COPY scripts/dev/linux-deps.sh /tmp/linux-deps.sh
RUN /tmp/linux-deps.sh --install \
    && rm -rf /var/lib/apt/lists/* /tmp/linux-deps.sh

# Zig, with a SHA-256 check.
RUN set -eu; \
    case "${TARGETARCH:-$(dpkg --print-architecture)}" in \
        arm64) zig_arch=aarch64; zig_sha="${ZIG_SHA256_AARCH64}" ;; \
        amd64) zig_arch=x86_64; zig_sha="${ZIG_SHA256_X86_64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSL -o /tmp/zig.tar.xz "https://ziglang.org/download/${ZIG_VERSION}/zig-${zig_arch}-linux-${ZIG_VERSION}.tar.xz"; \
    echo "${zig_sha}  /tmp/zig.tar.xz" | sha256sum -c -; \
    mkdir -p /opt/zig; \
    tar -xJf /tmp/zig.tar.xz -C /opt/zig --strip-components=1; \
    ln -s /opt/zig/zig /usr/local/bin/zig; \
    rm /tmp/zig.tar.xz; \
    zig version

# actionlint, with a SHA-256 check.
RUN set -eu; \
    case "${TARGETARCH:-$(dpkg --print-architecture)}" in \
        arm64) al_arch=arm64; al_sha="${ACTIONLINT_SHA256_ARM64}" ;; \
        amd64) al_arch=amd64; al_sha="${ACTIONLINT_SHA256_AMD64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSL -o /tmp/actionlint.tar.gz "https://github.com/rhysd/actionlint/releases/download/v${ACTIONLINT_VERSION}/actionlint_${ACTIONLINT_VERSION}_linux_${al_arch}.tar.gz"; \
    echo "${al_sha}  /tmp/actionlint.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/actionlint.tar.gz -C /usr/local/bin actionlint; \
    rm /tmp/actionlint.tar.gz; \
    actionlint -version

# shellcheck, with a SHA-256 check.
RUN set -eu; \
    case "${TARGETARCH:-$(dpkg --print-architecture)}" in \
        arm64) sc_arch=aarch64; sc_sha="${SHELLCHECK_SHA256_AARCH64}" ;; \
        amd64) sc_arch=x86_64; sc_sha="${SHELLCHECK_SHA256_X86_64}" ;; \
        *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    curl -fsSL -o /tmp/shellcheck.tar.xz "https://github.com/koalaman/shellcheck/releases/download/v${SHELLCHECK_VERSION}/shellcheck-v${SHELLCHECK_VERSION}.linux.${sc_arch}.tar.xz"; \
    echo "${sc_sha}  /tmp/shellcheck.tar.xz" | sha256sum -c -; \
    tar -xJf /tmp/shellcheck.tar.xz -C /usr/local/bin --strip-components=1 "shellcheck-v${SHELLCHECK_VERSION}/shellcheck"; \
    rm /tmp/shellcheck.tar.xz; \
    shellcheck --version

# rustup and the toolchains. RUSTUP_HOME is in the image, and all users can read it.
# The build uses a temporary CARGO_HOME. The rustup proxies go to /usr/local/bin, so that
# they work when the volume /ws hides nothing and CARGO_HOME (below) is empty.
ENV RUSTUP_HOME=/opt/rustup
RUN set -eu; \
    export CARGO_HOME=/opt/cargo-build PATH="/opt/cargo-build/bin:$PATH"; \
    curl -fsSL https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none; \
    rustup toolchain install "${RUST_STABLE_VERSION}" --profile minimal \
        -c rustfmt -c clippy -t wasm32-unknown-unknown; \
    rustup toolchain install "${RUST_UI_VERSION}" --profile minimal \
        -c rustfmt -c clippy -t wasm32-unknown-unknown; \
    triple=$(rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true); \
    [ -n "$triple" ] || triple=$(rustup show | sed -n 's/^Default host: //p'); \
    ln -s "${RUSTUP_HOME}/toolchains/${RUST_STABLE_VERSION}-${triple}" "${RUSTUP_HOME}/toolchains/stable-${triple}"; \
    rustup default "${RUST_STABLE_VERSION}"; \
    for f in /opt/cargo-build/bin/*; do ln -sf "$f" "/usr/local/bin/$(basename "$f")"; done; \
    chmod -R a+rX /opt/rustup /opt/cargo-build

# cargo-zigbuild and sccache. They go to /usr/local/bin.
RUN --mount=type=cache,id=perry-dev-cargo-registry,target=/opt/cargo-install \
    set -eu; \
    CARGO_HOME=/opt/cargo-install PATH="/usr/local/bin:$PATH" cargo install --locked --root /usr/local \
        "cargo-zigbuild@${CARGO_ZIGBUILD_VERSION}" "sccache@${SCCACHE_VERSION}"

# The tools must have the versions of mise.toml. The image does not use mise, so this check
# stops the build when the two files differ. Node comes from the base image: only the major
# version must agree. This step is late, so that a change of mise.toml does not build the
# Rust layers again.
COPY mise.toml /tmp/mise.toml
RUN set -eu; \
    want() { sed -n "s|^\"\{0,1\}$1\"\{0,1\} = \"\(.*\)\"\$|\1|p" /tmp/mise.toml; }; \
    check() { \
        [ "$2" = "$3" ] || { echo "$1: the image has $3, but mise.toml wants $2" >&2; exit 1; }; \
    }; \
    check zig "$(want zig)" "$(zig version)"; \
    check actionlint "$(want aqua:rhysd/actionlint)" "$(actionlint -version | head -n 1)"; \
    check shellcheck "$(want aqua:koalaman/shellcheck)" "$(shellcheck --version | sed -n 's/^version: //p')"; \
    check node-major "$(want node | cut -d. -f1)" "$(node --version | sed 's/^v//' | cut -d. -f1)"; \
    rm /tmp/mise.toml

# The caches are on the data volume (/ws), so they stay after the container is created again.
# CARGO_HOME holds the registry and the git checkouts. sccache holds the compiled objects.
# The runner runs pi as root, so the files that the agent writes belong to root, as the cache does.
ENV CARGO_HOME=/ws/cache/cargo \
    SCCACHE_DIR=/ws/cache/sccache \
    SCCACHE_CACHE_SIZE=20G \
    RUSTC_WRAPPER=sccache \
    CARGO_INCREMENTAL=0 \
    ZIG=/usr/local/bin/zig

ARG VERSION=dev
ARG REVISION=unknown
ARG CREATED=unknown
LABEL org.opencontainers.image.title="perry-workspace-dev" \
      org.opencontainers.image.description="The Perry workspace image with the tools to build and test Perry." \
      org.opencontainers.image.source="https://github.com/ssttevee/perry-agent" \
      org.opencontainers.image.licenses="MIT OR Apache-2.0" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}" \
      org.opencontainers.image.created="${CREATED}"
