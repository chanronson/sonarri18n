# syntax=docker/dockerfile:1
# Multi-arch (linux/amd64, linux/arm64): static musl binary + pinned static ffprobe
# on a pinned debian:trixie-slim runtime. §8.3, §15.

FROM rust:1.97.1-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS build
RUN apk add --no-cache build-base perl
WORKDIR /src
COPY Cargo.toml ./
COPY Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
# sharing=private: multi-arch builds run concurrently and must not share
# the cargo registry/target caches (concurrent unpack raced on .cargo-ok).
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=private \
    --mount=type=cache,target=/src/target,sharing=private \
    cargo build --release --locked && mkdir -p /out && cp /src/target/release/sonarri18n /out/sonarri18n

FROM mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138 AS ffmpeg

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN groupadd --gid 10001 sonarri18n \
    && useradd --uid 10001 --gid 10001 --create-home --shell /usr/sbin/nologin sonarri18n \
    && mkdir -p /data \
    && chown 10001:10001 /data
COPY --from=ffmpeg /ffprobe /usr/local/bin/ffprobe
COPY --from=build /out/sonarri18n /usr/local/bin/sonarri18n
USER 10001
VOLUME ["/data"]
EXPOSE 8080
ENTRYPOINT ["sonarri18n"]
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD ["sonarri18n", "healthcheck"]
