# Built from the repository root: docker build -f crates/sync/Dockerfile .
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p werkright-sync && cp target/release/werkright-sync /werkright-sync

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
WORKDIR /app
COPY --from=build /werkright-sync /app/werkright-sync
# The private werkright-sites checkout is mounted read only, WR_SITES points at its sites folder. Browser sources
# reach the sitedriver-chrome container through SITEDRIVER_CDP_URL.
ENTRYPOINT ["/app/werkright-sync"]
CMD ["daemon"]
