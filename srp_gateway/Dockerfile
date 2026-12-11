# syntax=docker/dockerfile:1
# Build from the repository root: docker build -f srp_gateway/Dockerfile .

FROM rust:1.88-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p srp_gateway \
    && cp target/release/srp_gateway /usr/local/bin/srp_gateway

FROM debian:bookworm-slim
# CA certificates for HTTPS healthchecks pings.
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home srp
COPY --from=build /usr/local/bin/srp_gateway /usr/local/bin/srp_gateway
# Relative paths in the config (keys, log file) are resolved from here.
WORKDIR /app
USER srp
ENTRYPOINT ["/usr/local/bin/srp_gateway"]
CMD ["-c", "/app/gateway.toml"]
