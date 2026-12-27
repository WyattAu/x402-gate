# x402-gate image — built on services01 (docker compose build).
# Multi-stage: full toolchain for the build, slim runtime with wget for the
# compose healthcheck. TLS uses rustls with compiled-in webpki roots, so no
# system CA bundle is needed at runtime.
FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p x402-gate

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends wget ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/x402-gate /srv/x402-gate/x402-gate
WORKDIR /srv/x402-gate
ENTRYPOINT ["/srv/x402-gate/x402-gate"]
CMD ["serve", "--config", "/etc/x402-gate/gate.toml"]
