# Build context: the server/ folder. Image for the DW Team compose stack (service "dwsync").
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked --bin dw-sync

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --home /data dwsync && install -d -o dwsync -g dwsync /data
COPY --from=build /src/target/release/dw-sync /usr/local/bin/dw-sync
ENV DW_SYNC_DB=/data/dw-sync.db
USER dwsync
VOLUME /data
EXPOSE 8787
ENTRYPOINT ["dw-sync"]
CMD ["serve", "--listen", "0.0.0.0:8787", "--trust-proxy"]
