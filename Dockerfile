# syntax=docker/dockerfile:1

# Trunk baut die Website. Dieselbe Version steht in .github/workflows/ci.yml.
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie AS trunk-amd64
ADD --checksum=sha256:755255661b7742c87dcf7f966d71c5b0b36cc45ab937305f3a5d297c46f5e797 \
    https://github.com/trunk-rs/trunk/releases/download/v0.22.3/trunk-x86_64-unknown-linux-gnu.tar.gz \
    /trunk.tar.gz
FROM --platform=$BUILDPLATFORM rust:1.100.1-slim-trixie AS trunk-arm64
ADD --checksum=sha256:daa2bc863f4efd682f0b7497f7e2f798072e36d76a127993b5a8c37eba6fb67f \
    https://github.com/trunk-rs/trunk/releases/download/v0.22.3/trunk-aarch64-unknown-linux-gnu.tar.gz \
    /trunk.tar.gz

# Die fertigen Dateien sind für jeden Prozessor gleich.
FROM trunk-$BUILDARCH AS website
RUN tar -xzf /trunk.tar.gz -C /usr/local/bin trunk
WORKDIR /source
COPY . .
# Der Commit steht später in der Website. `.git` gelangt absichtlich nicht hierher.
ARG EP_COMMIT
# Eigene Zwischenspeicher, weil Server und Website gleichzeitig gebaut werden.
# Zwei Cargos im selben Ordner kämen sich dabei in die Quere.
RUN --mount=type=cache,id=website-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=website-target,target=/source/target \
    rustup target add wasm32-unknown-unknown \
    && cd crates/ep-web \
    && trunk build --release --locked --dist /website

# Es gilt immer die Version aus rust-toolchain.toml. Weicht sie von der hier ab,
# lädt rustup sie nach. Der Bau dauert dann nur länger.
FROM rust:1.100.1-slim-trixie AS build
WORKDIR /source
COPY . .
ARG EP_COMMIT
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/source/target \
    cargo build --release --locked --package ep-server \
    && cp target/release/ep-server /ep-server \
    && mkdir /data /backups

# Enthält nur die nötigen Systembibliotheken, keine Shell und keine Paketverwaltung.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /ep-server /usr/local/bin/ep-server
COPY --from=website /website /usr/share/event-planner/website
# Pakete der Desktop-App, falls welche da sind. Siehe docs/APP-UPDATES.md.
COPY app-updates /usr/share/event-planner/app-updates
COPY LICENSE /usr/share/doc/event-planner/LICENSE
# Ein neues Volume übernimmt den Besitzer von hier. Sonst gehörte es root und der
# Server könnte nicht schreiben.
COPY --from=build --chown=65532:65532 /data /data
COPY --from=build --chown=65532:65532 /backups /backups
USER 65532:65532
ENV EP_LISTEN=0.0.0.0:8080 EP_DATA_DIR=/data \
    EP_WEB_DIR=/usr/share/event-planner/website \
    EP_APP_DIR=/usr/share/event-planner/app-updates
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --start-interval=1s \
    CMD ["/usr/local/bin/ep-server", "health"]
ENTRYPOINT ["/usr/local/bin/ep-server"]
