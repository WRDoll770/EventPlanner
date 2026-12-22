# syntax=docker/dockerfile:1

# Es gilt immer die Version aus rust-toolchain.toml. Weicht sie von der hier ab,
# lädt rustup sie nach. Der Bau dauert dann nur länger.
FROM rust:1.100.1-slim-trixie AS build
WORKDIR /source
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/source/target \
    cargo build --release --locked --package ep-server \
    && cp target/release/ep-server /ep-server \
    && mkdir /data /backups

# Enthält nur die nötigen Systembibliotheken, keine Shell und keine Paketverwaltung.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /ep-server /usr/local/bin/ep-server
COPY LICENSE /usr/share/doc/event-planner/LICENSE
# Ein neues Volume übernimmt den Besitzer von hier. Sonst gehörte es root und der
# Server könnte nicht schreiben.
COPY --from=build --chown=65532:65532 /data /data
COPY --from=build --chown=65532:65532 /backups /backups
USER 65532:65532
ENV EP_LISTEN=0.0.0.0:8080 EP_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --start-interval=1s \
    CMD ["/usr/local/bin/ep-server", "health"]
ENTRYPOINT ["/usr/local/bin/ep-server"]
