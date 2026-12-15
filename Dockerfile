FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p werkright-api && cp target/release/werkright-api /werkright-api

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /werkright-api /usr/local/bin/werkright-api
ENV BIND=0.0.0.0:8080
EXPOSE 8080
CMD ["werkright-api"]
