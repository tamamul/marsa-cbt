FROM rust:1-bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl && rm -rf /var/lib/apt/lists/* \
 && useradd -r app && mkdir /data && chown app /data
COPY --from=build /app/target/release/marsa-cbt /usr/local/bin/
USER app
EXPOSE 8091
HEALTHCHECK --interval=30s --timeout=3s CMD curl -fsS http://localhost:8091/health || exit 1
CMD ["marsa-cbt"]
