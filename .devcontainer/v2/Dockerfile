# gnostic publishes protoc-gen-openapi only as Go source, so it's built here.
FROM golang:1.27.4-trixie AS protoc-gen-openapi
# Keep this in step with .github/workflows/v2.yml.
ARG PROTOC_GEN_OPENAPI_VERSION=0.7.0
RUN CGO_ENABLED=0 go install "github.com/google/gnostic/cmd/protoc-gen-openapi@v${PROTOC_GEN_OPENAPI_VERSION}"

FROM mcr.microsoft.com/devcontainers/rust:1-trixie

# Keep these in step with .github/workflows/v2.yml.
ARG BUF_VERSION=1.76.0
ARG API_LINTER_VERSION=2.4.1
ARG CARGO_LLVM_COV_VERSION=0.9.4

COPY --from=protoc-gen-openapi /go/bin/protoc-gen-openapi /usr/local/bin/protoc-gen-openapi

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
      | tar -xz -C /usr/local/bin cargo-llvm-cov
