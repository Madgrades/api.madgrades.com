FROM mcr.microsoft.com/devcontainers/rust:1-trixie

# Keep these in step with .github/workflows/v2.yml.
ARG BUF_VERSION=1.76.0
ARG API_LINTER_VERSION=2.4.1
ARG CARGO_LLVM_COV_VERSION=0.9.4
ARG SQLX_CLI_VERSION=0.9.1
ARG SQLFLUFF_VERSION=4.5.0

RUN set -eux; \
    arch="$(uname -m)"; \
    case "$arch" in \
      x86_64) go_arch=amd64 ;; \
      aarch64) go_arch=arm64 ;; \
      *) echo "unsupported architecture: $arch" >&2; exit 1 ;; \
    esac; \
    curl -fsSL -o /usr/local/bin/buf \
      "https://github.com/bufbuild/buf/releases/download/v${BUF_VERSION}/buf-Linux-${arch}"; \
    chmod +x /usr/local/bin/buf; \
    curl -fsSL "https://github.com/googleapis/api-linter/releases/download/v${API_LINTER_VERSION}/api-linter-${API_LINTER_VERSION}-linux-${go_arch}.tar.gz" \
      | tar -xz -C /usr/local/bin api-linter; \
    curl -fsSL "https://github.com/taiki-e/cargo-llvm-cov/releases/download/v${CARGO_LLVM_COV_VERSION}/cargo-llvm-cov-${arch}-unknown-linux-gnu.tar.gz" \
      | tar -xz -C /usr/local/bin cargo-llvm-cov \
    && cargo install sqlx-cli@"${SQLX_CLI_VERSION}" --locked --no-default-features \
      --features sqlite,rustls

# sqlfluff lints the server's .sql files (v2/docs/sql-style.md).
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-pip \
    && pip3 install --break-system-packages "sqlfluff==${SQLFLUFF_VERSION}" \
    && rm -rf /var/lib/apt/lists/*
