# syntax=docker/dockerfile:1
# Skeleton image definition; final pinned digests and ffprobe install are
# completed in the Docker packaging task.
FROM rust:1-alpine AS build
WORKDIR /src
COPY Cargo.toml ./
COPY src ./src
RUN cargo build --release

FROM debian:trixie-slim
RUN useradd --uid 10001 --create-home sonarri18n \
    && mkdir -p /data \
    && chown 10001:10001 /data
COPY --from=build /src/target/release/sonarri18n /usr/local/bin/sonarri18n
USER 10001
VOLUME ["/data"]
EXPOSE 8080
ENTRYPOINT ["sonarri18n"]
HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD ["sonarri18n", "healthcheck"]
