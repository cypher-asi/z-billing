# zid-server image for the Vercel Container runtime (see vercel.json).
# Build context is the workspace root: zid-server depends on sibling crates.
#   docker build -f crates/zid-server/Dockerfile .

FROM rust:1-bookworm AS builder
# clang and cmake build librocksdb-sys; libssl-dev serves reqwest's native TLS.
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang libclang-dev cmake pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p zid-server \
    && cp target/release/zid-server /usr/local/bin/zid-server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /usr/local/bin/zid-server /usr/local/bin/zid-server
WORKDIR /app
# Vercel routes container traffic to port 80 unless PORT is set in the project.
# Root is kept so the server can bind port 80.
ENV BIND_ADDRESS=0.0.0.0:80 \
    RUN_MODE=prod \
    RUST_LOG=zid_server=info,tower_http=info
EXPOSE 80
CMD ["zid-server"]
